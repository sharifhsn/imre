//! Emit checked operations using the storage and ownership of each operand.

mod branches;
mod comparisons;
mod dictionaries;
mod handlers;
mod indexed_walk;
mod iteration;
mod join;
mod list_parts;
mod modular;
mod nested_walk;
mod sequences;
mod sift;
mod string_dispatch;
mod word64;
mod word_frames;
use crate::policy::words::word_operation;
pub(super) use modular::{LOW_WORD, WRAP_WORD};

pub(super) use iteration::LoopEdges;
use join::ValueJoin;
pub(super) use list_parts::filtered_lists;
use ruff_python_ast::UnaryOp;

use super::callables::NativeCallTarget;
use super::records;
use super::{Binary, Builtin, Expr, ExprKind, Statement, Type};
use super::{Emitter, Value, none, small};
use super::{Operand, Ownership, body::FunctionBody};

impl Emitter<'_, '_> {
    fn body(&mut self) -> &mut FunctionBody {
        &mut self.body
    }

    fn jump_open(&mut self, dest: &str) {
        let body = self.body();
        if !body.terminated {
            body.jump(dest);
        }
    }

    /// Emit a conditional suite and continue on the false edge when the true
    /// suite transfers control elsewhere.
    pub(super) fn when(&mut self, test: &str, yes: impl FnOnce(&mut Self)) {
        let take = self.label();
        let end = self.label();
        let body = self.body();
        if !body.terminated {
            body.branch(test, &take, &end);
        }
        self.body().start(&take);
        yes(self);
        self.jump_open(&end);
        self.body().start(&end);
    }

    /// Evaluate the exception before its optional cause. Both operands unwind
    /// with the emitter's other temporaries.
    fn raise_statement(&mut self, raised: Option<&crate::ir::RaisedException>) {
        let Some(raised) = raised else {
            self.void_call("imre_exception_reraise", &[]);
            self.body.end("unreachable");
            return;
        };
        let mut exception = self.operand(&raised.exception);
        let cause = raised.cause.as_deref().map(|cause| self.operand(cause));
        if let Some(cause) = cause {
            let ptr = self.instruction(format!("inttoptr i64 {} to ptr", cause.value.operand));
            let call = format!(
                "call ptr @imre_exception_with_cause(ptr {}, ptr {ptr})",
                exception.value.operand
            );
            exception = self.attach_exception(exception, call);
            self.release_operand(&cause);
        }
        let mut site = raised.origin.as_deref();
        while let Some(origin) = site {
            let call = self.exception_frame(&exception.value.operand, origin);
            exception = self.attach_exception(exception, call);
            site = origin.frame.caller.as_ref();
        }
        self.void_call("imre_exception_raise", &[&exception.value]);
        self.release_operand(&exception);
        self.body.end("unreachable");
    }

    pub(super) fn integer_word(&mut self, op: Binary, left: &str, right: &str) -> Value {
        let value = self.body().integer_arithmetic(op, left, right, false);
        if matches!(op, Binary::FloorDivide | Binary::Modulo) {
            self.check_int_word(&value.operand);
        } else if !op.is_plain_arithmetic() {
            self.check_error();
        }
        self.owned(value)
    }

    fn insert(&mut self, op: &Builtin, exprs: &[Expr]) -> Value {
        let [target, item] = exprs else {
            unreachable!("checked collection operands")
        };
        let immediate = target.ty == Type::ListInt && Self::immediate_integer(item);
        let container = if immediate {
            self.immediate_receiver(target)
        } else {
            self.operand(target)
        };
        if matches!(op, Builtin::Append)
            && let Some(row) = self.packed_constructor(item)
        {
            self.append_packed(&container.value, row);
            self.release_operand(&container);
            return none();
        }
        let value = if immediate {
            self.immediate_receiver(item)
        } else {
            self.operand(item)
        };
        if matches!(op, Builtin::SetAdd) {
            self.set_member(&container.value, &value.value, true);
            self.release_operand(&container);
            self.release_operand(&value);
        } else {
            if let Some(window) = self.byte_output_window(target) {
                self.append_private_bytes(window, &container.value, &value.value, None);
                self.release_operand(&value);
            } else {
                self.append(&container.value, &value);
            }
            self.release_operand(&container);
        }
        none()
    }

    /// Keep the receiver alive across key evaluation and release both operands after deletion.
    fn delete_item(&mut self, receiver: &Expr, key: &Expr) -> Value {
        let receiver = self.operand(receiver);
        let key = self.operand(key);
        self.at_builtin_origin(&Builtin::DeleteItem, |code| {
            let word = code.key_word(&key.value);
            code.checked_status(format!(
                "call i32 @imre_dict_delete(ptr {}, i64 {word})",
                receiver.value.operand
            ));
            code.release_operand(&receiver);
            code.release_operand(&key);
        });
        none()
    }

    /// The index may raise, but it cannot replace a field or row that owns
    /// the list. Updating an exact integer cannot run a finalizer either.
    fn can_borrow_int_list(&self, table: &Expr, key: &Expr) -> bool {
        !self.plain_native && table.ty == Type::ListInt && super::read_only_integer(key)
    }

    fn subscript(&mut self, op: &Builtin, operands: &[Expr], returns: Type) -> Value {
        let [base_expr, key_expr] = operands else {
            unreachable!("checked subscript operands")
        };
        if let Some(value) = self.selected_split(op, operands) {
            return value;
        }
        let base = if matches!(op, Builtin::ListGet(_))
            && (matches!(key_expr.kind, ExprKind::Local(_) | ExprKind::Int(_))
                || self.can_borrow_int_list(base_expr, key_expr))
        {
            self.immediate_receiver(base_expr)
        } else {
            self.operand(base_expr)
        };
        let buffer = self.fixed_int_buffer_slot(base_expr);
        let (key_expr, offset) = self.view_index(key_expr, buffer.is_some());
        let key = self.operand(key_expr);
        self.at_builtin_origin(op, |e| {
            let result = if let Some(slot) = buffer {
                e.fixed_int_get(slot, &key.value, offset)
            } else {
                let nonnegative = matches!(op, Builtin::ListGet(_) | Builtin::BytesGet)
                    && e.nonnegative_index(key_expr);
                e.get_item(&base.value, &key.value, returns, nonnegative)
            };
            e.release_operand(&base);
            e.release_operand(&key);
            result
        })
    }

    fn unary_expression(&mut self, op: UnaryOp, operand: &Expr, expr: &Expr) -> Value {
        let direct = self.ranges.integer(expr).is_some() && self.ranges.integer(operand).is_some();
        let input = self.operand(operand);
        let scalar = &input.value;
        let result = match op {
            UnaryOp::Not => Value {
                ty: Type::Bool,
                operand: self.instruction(format!("xor i1 {}, true", scalar.operand)),
                small_integer: false,
            },
            UnaryOp::USub if scalar.ty == Type::Float => Value {
                ty: Type::Float,
                operand: self.instruction(format!("fneg double {}", scalar.operand)),
                small_integer: false,
            },
            UnaryOp::USub if direct => {
                self.small_binary(Binary::Subtract, &small(0), scalar, false, None)
            }
            UnaryOp::USub => self.binary(Binary::Subtract, &small(0), scalar),
            UnaryOp::Invert if direct => {
                self.small_binary(Binary::BitXor, scalar, &small(-1), false, None)
            }
            UnaryOp::Invert => self.binary(Binary::BitXor, scalar, &small(-1)),
            UnaryOp::UAdd => return self.own_operand(input),
        };
        self.release_operand(&input);
        result
    }

    fn binary_expression(&mut self, op: Binary, left: &Expr, right: &Expr, expr: &Expr) -> Value {
        if !self.plain_native
            && let Some(value) = self.specialized_binary(op, left, right, expr)
        {
            return value;
        }
        if self.module.policy.wraps_integers()
            && expr.ty == Type::Int
            && word_operation(op, left, right)
            && (self.plain_native
                || matches!(op, Binary::Wrap64(_))
                || self.ranges.integer(expr).is_none()
                || self.ranges.integer(left).is_none()
                || self.ranges.integer(right).is_none())
        {
            if let Some(result) = self.tagged_word_update(op, left, right) {
                return result;
            }
            let raw = self.word_binary_expression(op, left, right);
            return self.encode_i64(&raw);
        }
        let (a, b) = if !self.plain_native && left.ty == Type::Int && right.ty == Type::Int {
            let a = self.integer_operand(left, Some(right));
            let b = self.integer_operand(right, None);
            (a, b)
        } else {
            (self.operand(left), self.operand(right))
        };
        let result = if !self.plain_native
            && let Some((tir, facts)) = crate::tir::IntegerTir::at(expr, self.ranges)
            && let ExprKind::Binary(_, _, _, origin) = expr.kind
        {
            let start = self.body.code.len();
            let value = match tir {
                crate::tir::IntegerTir::Immediate { op, left, right } => {
                    self.small_binary(op.binary(), &a.value, &b.value, false, Some((left, right)))
                }
                crate::tir::IntegerTir::GuardedTagged { op } => {
                    self.integer_word(op.binary(), &a.value.operand, &b.value.operand)
                }
            };
            if let Some(id) = crate::tir::emission(|| {
                serde_json::json!({
                    "origin":origin,"facts":facts,"tir":tir,"inputs":[a.value.operand,b.value.operand],
                    "result":value.operand,"llvm":&self.body.code[start..],
                })
            }) {
                self.body.line(format!("; imre.tir emission={id}"));
            }
            value
        } else {
            self.bounded_binary(op, expr, (left, &a.value), (right, &b.value))
                .unwrap_or_else(|| self.binary(op, &a.value, &b.value))
        };
        self.release_operand(&a);
        self.release_operand(&b);
        result
    }

    pub(super) fn emit_value(&mut self, expr: &Expr) -> Value {
        match &expr.kind {
            ExprKind::Int(text) => text
                .parse::<i64>()
                .ok()
                .and_then(crate::ir::tagged_integer)
                .map(small)
                .unwrap_or_else(|| self.pooled_literal(text.as_bytes(), Type::Int)),
            ExprKind::Str(text) => Value {
                ty: expr.ty,
                ..self.pooled_literal(text.as_bytes(), Type::Str)
            },
            ExprKind::Float(value) => Value {
                ty: Type::Float,
                operand: format!("0x{:016X}", value.to_bits()),
                small_integer: false,
            },
            ExprKind::Bytes(value) => self.pooled_literal(value, Type::Bytes),
            ExprKind::Bool(value) => Value {
                ty: Type::Bool,
                operand: u8::from(*value).to_string(),
                small_integer: false,
            },
            ExprKind::None => none(),
            ExprKind::Builtin(Builtin::GlobalGet(slot) | Builtin::MutableGlobalGet(slot), args)
                if args.is_empty() =>
            {
                let value = self.global_read(*slot, expr);
                self.retain(&value);
                value
            }
            ExprKind::Local(slot) => self.load(*slot, self.ranges.integer(expr).is_some()),
            ExprKind::Bind(slot, rhs) => self.bind_value(*slot, rhs, Ownership::Owned),
            ExprKind::List(items) | ExprKind::Set { values: items, .. } => {
                self.native_sequence(expr.ty, items, false)
            }
            ExprKind::Tuple(items) => self.tuple(expr.ty, items, None),
            ExprKind::Compare(values, ops) => self.comparisons(values, ops),
            ExprKind::Conditional(test, yes, no) => self.conditional_value(test, yes, no),
            ExprKind::Boolean(..) | ExprKind::BooleanValue(..) => self.boolean_expression(expr),
            ExprKind::Binary(op, left, right, ..) => self.binary_expression(*op, left, right, expr),
            ExprKind::Invoke { callable, args } => {
                let target = NativeCallTarget::Callable(self.operand(callable));
                self.native_call(target, args, expr.ty)
            }
            ExprKind::Unary(op, value) => self.unary_expression(*op, value, expr),
            ExprKind::Scope { body, value, clear } => self.scoped_expression(body, value, clear),
            ExprKind::Dict(entries) => self.dictionary(expr.ty, entries),
            ExprKind::Builtin(op, args) => self.emit_builtin(op, args, expr.ty),
            // A narrowed float already carries the box required by the result.
            ExprKind::Present(value)
                if value.ty == Type::Float
                    && let ExprKind::Unwrap(owner) = &value.kind
                    && owner.ty == expr.ty =>
            {
                self.expr(owner)
            }
            ExprKind::Present(value) => {
                let value = self.operand(value);
                let value = self.own_operand(value);
                self.present(value, expr.ty)
            }
            ExprKind::Absent(value) => {
                let value = self.expr(value);
                self.release(&value);
                Value {
                    ty: expr.ty,
                    ..none()
                }
            }
            ExprKind::Unwrap(value) => self.unwrap_optional(value, expr.ty),
            ExprKind::Call(id, args)
                if self.word_functions.contains(*id)
                    && args.values.iter().all(|v| v.ty == Type::Int) =>
            {
                let raw = self.word_call(*id, args);
                if expr.ty == Type::Bool {
                    Value::condition(raw)
                } else {
                    self.encode_i64(&raw)
                }
            }
            ExprKind::Call(id, args) => {
                self.native_call(NativeCallTarget::Function(*id), args, expr.ty)
            }
            ExprKind::Callable { function, receiver } => {
                self.callable_value(expr.ty, *function, receiver.as_deref())
            }
            ExprKind::Construct { initializer, args } => {
                self.construct_record(expr.ty, *initializer, args)
            }
            ExprKind::Exception { kind, message } => {
                self.exception_value(*kind, message.as_deref())
            }
            ExprKind::Field(receiver, index) => {
                if let Some(snapshot) = self.struct_snapshot(receiver) {
                    let ptr = self.field_pointer(&snapshot, *index);
                    self.field_value(&ptr, expr.ty)
                } else {
                    let receiver = self.immediate_receiver(receiver);
                    let value = self.get_field(&receiver.value, *index, expr.ty);
                    self.release_operand(&receiver);
                    value
                }
            }
        }
    }

    fn emit_builtin(&mut self, op: &Builtin, args: &[Expr], returns: Type) -> Value {
        if self.module.policy.wraps_integers()
            && returns == Type::Int
            && let Some(raw) = self.word_builtin(op, args)
        {
            return self.encode_i64(&raw);
        }
        // A single bare %s applied to exact text has no conversion effects.
        // Escapes, flags, packs and dynamic templates use the normal formatter.
        if let (Builtin::PercentFormat, [template, text]) = (op, args)
            && let ExprKind::Str(template) = &template.kind
            && let Some((prefix, suffix)) = template.split_once("%s")
            && !prefix.contains('%')
            && !suffix.contains('%')
            && let Some(result) = self.surround_literal(prefix, text, suffix)
        {
            return result;
        }
        if self.unobserved_identity
            && let (Builtin::Str(origin), [arg]) = (op, args)
            && arg.ty == Type::Int
            && let ExprKind::Local(slot) = arg.kind
            && self.borrowed_params[slot]
        {
            let integer = self.operand(arg);
            let text = self.call_at(
                "imre_int_str_repeated",
                Type::Str,
                &[&integer.value],
                origin.as_deref(),
            );
            self.release_operand(&integer);
            return text;
        }
        if !self.plain_native
            && let (Builtin::Print, [line]) = (op, args)
            && (matches!(line.kind, ExprKind::Builtin(Builtin::FormatJoin, _))
                || line
                    .string_addends()
                    .is_some_and(|(a, b)| a.is_string_concat() || b.is_string_concat()))
        {
            let (scratch, count, owners) = self.concat_parts(super::concat_leaves(self, line));
            self.checked_status(format!(
                "call i32 @imre_print_parts(ptr {scratch}, i64 {count})"
            ));
            for owner in &owners {
                self.release_operand(owner);
            }
            return none();
        }
        if !self.plain_native
            && let (Builtin::Ord, [character]) = (op, args)
            && let ExprKind::Builtin(get @ Builtin::StringGet, operands) = &character.kind
        {
            // Preserve subscript evaluation order, operand roots and error cleanup.
            // The result type requests the scalar without materializing a string.
            return self.subscript(get, operands, Type::Int);
        }
        match op {
            Builtin::ListGet(_)
            | Builtin::TupleGet
            | Builtin::TupleIndex
            | Builtin::StringGet
            | Builtin::BytesGet
            | Builtin::DictGet => self.subscript(op, args, returns),
            Builtin::DeleteItem => {
                let [receiver, key] = args else {
                    unreachable!("checked deletion operands")
                };
                self.delete_item(receiver, key)
            }
            Builtin::Append | Builtin::SetAdd => self.insert(op, args),
            Builtin::FormatJoin => self.concat(args.iter().collect()),
            _ => self.builtin(op, args, returns),
        }
    }

    pub(super) fn emit_statement(&mut self, stmt: &Statement) {
        match stmt {
            Statement::Assign(slot, expr) if self.word_snapshots.get(*slot) == Some(&true) => {
                let word = self.word_operand(expr);
                self.line(format!("store i64 {word}, ptr %snapshot{slot}"));
            }
            Statement::Assign(slot, expr) => {
                let Some(previous_small) = self.prepare_assignment(*slot, expr) else {
                    return;
                };
                let value = self.expr(expr);
                self.assign_native(*slot, value, previous_small);
            }
            Statement::UnpackSplitInts {
                input,
                length,
                items,
                mapped_origin,
            } => {
                self.unpack_split_ints(input, *length, items, mapped_origin.as_deref());
            }
            Statement::AugmentItem(receiver, key, op, rhs) => {
                self.augment_item(receiver, key, *op, rhs)
            }
            Statement::Expr(expr) => {
                if !self.consume_expression(expr) {
                    let value = self.expr(expr);
                    self.release(&value);
                }
            }
            Statement::Return(expr) => {
                let value = self.expr(expr);
                self.forget(&value);
                self.route(super::Completion::Return(value));
            }
            Statement::Raise(raised) => self.raise_statement(raised.as_ref()),
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => self.try_statement(body, handlers, orelse, finalbody),
            Statement::Clear(slot) => self.clear_slots(&[*slot]),
            Statement::Scope { body, clear } => self.scoped_suite(body, clear),
            Statement::While(test, body, otherwise) => {
                self.while_suite(stmt, test, body, otherwise)
            }
            Statement::If(test, yes, no) => self.conditional_suite(stmt, test, yes, no),
            Statement::SetItem(order, table, key, value) => {
                self.store_item(*order, table, key, value)
            }
            Statement::IterNext {
                iterator,
                key,
                value,
                ready,
                kind,
            } => self.iter_next(*iterator, *key, *value, *ready, *kind),
            Statement::Break | Statement::Continue | Statement::Exhaust => self.loop_transfer(stmt),
            Statement::Move(target, source) => self.move_local(*target, *source),
            Statement::SetField(receiver, field, rhs)
                if self.module.word_field(receiver.ty, *field) =>
            {
                // Python evaluates the RHS before the target. No reference
                // to the old or new integer survives across either evaluation.
                let word = self.word_operand(rhs);
                let receiver = self.operand(receiver);
                let slot = self.field_pointer(&receiver.value, *field);
                self.line(format!("store i64 {word}, ptr {slot}"));
                self.release_operand(&receiver);
            }
            Statement::AugmentField(receiver, field, op, rhs)
                if self.module.word_field(receiver.ty, *field) =>
            {
                // Augmented assignment snapshots the original address and
                // value before the RHS can mutate the aliased receiver.
                let receiver = self.operand(receiver);
                let slot = self.field_pointer(&receiver.value, *field);
                let left = self.instruction(format!("load i64, ptr {slot}"));
                let right = self.word_operand(rhs);
                let word = self.word_operator(*op, &left, &right);
                self.line(format!("store i64 {word}, ptr {slot}"));
                self.release_operand(&receiver);
            }
            Statement::SetField(receiver, field, rhs) => {
                let value = self.operand(rhs);
                let receiver = self.operand(receiver);
                if self.plain_native {
                    self.set_field(&receiver.value, *field, &value.value);
                    self.release_operand(&receiver);
                    self.release_operand(&value);
                } else {
                    // Target evaluation may raise. Keep the RHS in the
                    // cleanup set until its destination is known to exist.
                    self.acquire_field_owner(&value);
                    self.replace_field(&receiver.value, *field, &value.value);
                    self.release_operand(&receiver);
                }
            }
            Statement::AugmentField(receiver, field, op, rhs) => {
                let receiver = self.operand(receiver);
                let old = self.field_update_operand(&receiver.value, *field, rhs);
                // Integer operations consume both words before the store.
                // No later argument may invalidate a borrowed list element.
                let right =
                    if !self.plain_native && old.value.ty == Type::Int && rhs.ty == Type::Int {
                        self.integer_operand(rhs, None)
                    } else {
                        self.operand(rhs)
                    };
                let value = self.binary(*op, &old.value, &right.value);
                self.forget(&value);
                self.replace_field(&receiver.value, *field, &value);
                self.release_operand(&right);
                self.release_operand(&old);
                self.release_operand(&receiver);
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
                // The proof covers the hidden cursor and its final increment,
                // independently of reassignment of the visible target.
                let small_cursor = self.ranges.range_cursor(stmt).is_some();
                self.range_loop(
                    small_cursor,
                    [*target, *cursor, *stop, *step],
                    args,
                    body,
                    orelse,
                );
            }
        }
    }

    /// Install fixed list views after the last operation that can invalidate their backing storage.
    /// Report whether a specialized walk was emitted so the caller can
    /// join its immediate returns after ordinary local cleanup.
    pub(crate) fn emit_function(
        &mut self,
        function: &crate::ir::Function,
        walk_exit: Option<&str>,
    ) -> bool {
        self.private_float_records(function);
        self.float_row_sweeps(function);
        self.enter_integer_fields(function);
        if self.nested_integer_walk(function, walk_exit) {
            return true;
        }
        let mut statements = function.body.as_slice();
        let list_views = self.int_buffer_region(function, statements);
        if let Some((start, slots)) = list_views {
            self.emit_block(&statements[..start]);
            if self.body.terminated {
                return false;
            }
            self.enter_int_buffer_region(slots);
            statements = &statements[start..];
        }
        self.emit_block(statements);
        false
    }

    pub(crate) fn emit_block(&mut self, mut remaining: &[Statement]) {
        let incoming = self.temporaries.clone();
        while let Some((stmt, tail)) = remaining.split_first() {
            if self.body.terminated {
                break;
            }
            let fused = self.fused_statements(remaining);
            if fused != 0 {
                remaining = &remaining[fused..];
            } else {
                self.emit_statement(stmt);
                remaining = tail;
            }
            debug_assert!(
                self.temporaries
                    .iter()
                    .map(|value| (&value.operand, value.ty))
                    .eq(incoming.iter().map(|value| (&value.operand, value.ty))),
                "statement changed its enclosing expression owners"
            );
        }
    }
}

impl Emitter<'_, '_> {
    /// Both fixed exception annotations return a retained alias of the original.
    fn attach_exception(&mut self, previous: Operand, call: String) -> Operand {
        let operand = self.instruction(call);
        self.release_operand(&previous);
        Operand {
            value: self.owned(Value {
                ty: Type::Exception,
                operand,
                small_integer: false,
            }),
            ownership: Ownership::Owned,
        }
    }

    /// An immediate consumer may borrow the new binding. Other consumers own the RHS
    /// independently of any conversion or subsequent replacement of the stored value.
    pub(super) fn bind_value(&mut self, slot: usize, rhs: &Expr, ownership: Ownership) -> Value {
        let value = self.expr(rhs);
        if matches!(ownership, Ownership::Owned) {
            self.retain(&value);
        }
        let storage = self.locals[slot];
        let stored = if storage == value.ty {
            value.clone()
        } else if value.ty == Type::None {
            Value {
                ty: storage,
                operand: "0".into(),
                small_integer: false,
            }
        } else if matches!(
            self.module.types.payload(storage).unwrap_or(storage),
            Type::Union(_)
        ) && self.module.types.payload(storage) != Some(value.ty)
        {
            // Bind preserves the original RHS. Only the stored copy needs
            // the member's tag, exactly as for an ordinary assignment.
            self.union_inject(value.clone(), storage)
        } else {
            self.present(value.clone(), storage)
        };
        self.store(slot, &stored);
        value
    }

    fn prepare_assignment(&mut self, slot: usize, expression: &Expr) -> Option<bool> {
        if self.byte_prepend_slot == Some(slot)
            && let Some(prefix) = super::byte_prepend::prefix(slot, expression)
        {
            self.prepend_bytes(slot, prefix);
            return None;
        }
        if let Some(cursor) = self.forward_cursors.get(&slot).cloned() {
            self.assign_forward_cursor(slot, expression, cursor);
            return None;
        }
        if let ExprKind::Builtin(Builtin::SplitRowSource { byte, trim }, args) = &expression.kind {
            let (data, len) = if self.line_slots[slot] {
                self.assign_line(slot, expression);
                self.line_data(slot)
            } else {
                let value = self.expr(&args[0]);
                self.store(slot, &value);
                (value.operand, "-1".to_owned())
            };
            self.line(format!("call void @imre_row_prepare(ptr {data}, i64 {len}, ptr %text_fields{slot}, i32 {byte}, i1 {trim})"));
            return None;
        }
        if self.line_slots[slot] {
            self.assign_line(slot, expression);
            return None;
        }
        if let ExprKind::Builtin(Builtin::SplitIntSource(mask), args) = &expression.kind {
            let value = self.expr(&args[0]);
            self.line(format!("call void @imre_str_prepare_int_fields(ptr {}, ptr %split_fields{slot}, i32 {mask})", value.operand));
            self.store(slot, &value);
            return None;
        }
        if let ExprKind::Builtin(
            Builtin::SplitTextSource {
                fields,
                byte,
                strip,
                count_all,
            },
            args,
        ) = &expression.kind
        {
            let value = self.expr(&args[0]);
            let operands = format!(
                "ptr {}, ptr %text_fields{slot}, i32 {fields}, i32 {}, i1 {count_all}",
                value.operand,
                byte.map_or(-1, i32::from)
            );
            self.line(match strip {
                Some(trim) => format!(
                    "call void @imre_str_split_spans({operands}, i32 {})",
                    i32::from(*trim)
                ),
                None => format!("call void @imre_str_field_spans({operands})"),
            });
            self.store(slot, &value);
            return None;
        }
        if self.locals[slot] == Type::ByteOutput
            && matches!(&expression.kind, ExprKind::List(values) if values.is_empty())
        {
            let value = self.call("imre_byte_output_new", Type::ByteOutput, &[]);
            if self.byte_output_owners.get(slot) == Some(&Some(slot)) {
                self.line(format!(
                    "store {{ ptr, i64, i64 }} zeroinitializer, ptr %byte_window{slot}"
                ));
            }
            self.store(slot, &value);
            return None;
        }
        if self.struct_locals[slot] {
            let value = self
                .struct_snapshot(expression)
                .expect("checked scalar struct source");
            self.store_borrowed(slot, &value);
            return None;
        }
        if self.borrowed_locals[slot] {
            let value = self.emit_checked_projection(expression);
            self.store_borrowed(slot, &value);
            return None;
        }
        if self.plain_native {
            return Some(false);
        }
        if self.concat_assign(slot, expression) {
            return None;
        }
        if !self.loops.is_empty()
            && let Some(fields) = records::replacement_fields(self.module, expression)
        {
            self.assign_loop_record(slot, fields);
            return None;
        }
        Some(self.assignment_replaces_small(slot, expression))
    }

    fn assign_native(&mut self, slot: usize, value: Value, previous_small: bool) {
        self.store_with_previous_small(slot, &value, previous_small);
        if self.fixed_int_lists[slot] {
            self.remember_int_buffer(slot, &value);
        }
    }

    fn consume_expression(&mut self, expression: &Expr) -> bool {
        // Global reads have passed the initialization check by this point.
        // Like literals (including docstrings), they're safe to discard.
        if matches!(
            expression.kind,
            ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::Bool(_)
                | ExprKind::Str(_)
                | ExprKind::Bytes(_)
                | ExprKind::None
                | ExprKind::Builtin(Builtin::GlobalGet(_) | Builtin::MutableGlobalGet(_), _)
        ) {
            true
        } else if let ExprKind::Builtin(Builtin::TextWrite, args) = &expression.kind {
            self.write_discard(args);
            true
        } else {
            false
        }
    }

    fn specialized_binary(
        &mut self,
        op: Binary,
        left: &Expr,
        right: &Expr,
        expression: &Expr,
    ) -> Option<Value> {
        if let Some(result) = self
            .lowest_bit(expression)
            .or_else(|| self.masked_integer(expression))
        {
            return Some(result);
        }
        if expression.string_addends().is_some() {
            let parts = super::concat_leaves(self, expression);
            return Some(self.concat(parts));
        }
        if op == Binary::Add
            && let Some(value) = self.join_list_parts(expression)
        {
            return Some(value);
        }
        if matches!(op, Binary::Add)
            && matches!(&left.kind, ExprKind::Builtin(Builtin::IntBounded { .. }, _))
            && let Some(slot) = self.active_subtotal().map(str::to_owned)
        {
            let subtotal = self.instruction(format!("load i64, ptr {slot}"));
            let term = self.operand(right);
            let decoded = self.instruction(format!("ashr i64 {}, 1", term.value.operand));
            let updated = self.instruction(format!("add nsw i64 {subtotal}, {decoded}"));
            self.release_operand(&term);
            self.line(format!("store i64 {updated}, ptr {slot}"));
            return Some(self.tag_small(&updated));
        }
        if matches!(op, Binary::Add | Binary::Subtract)
            && left.ty == Type::Int
            && right.ty == Type::Int
            && let ExprKind::Int(digits) = &right.kind
            && right.tagged_integer_literal().is_none()
        {
            let n: i128 = digits.parse().ok()?;
            let delta = if matches!(op, Binary::Subtract) {
                n.checked_neg()?
            } else {
                n
            };
            let delta = i64::try_from(delta).ok()?;
            let value = self.operand(left);
            let word = self.instruction(format!(
                "call i64 @imre_int_offset(i64 {}, i64 {delta})",
                value.value.operand
            ));
            self.release_operand(&value);
            return Some(self.unpack_word(word, Type::Int));
        }
        None
    }

    /// The frontend stages divmod's arguments in locals. After scalarization
    /// the two tuple fields may be adjacent assignments instead. Only combine
    /// reads of the same unchanged integers, leaving bounded arithmetic inline.
    fn integer_divmod(
        &mut self,
        quotient: &Expr,
        remainder: &Expr,
        overwritten: Option<usize>,
    ) -> Option<[Value; 2]> {
        let ExprKind::Binary(Binary::FloorDivide, a, b, ..) = &quotient.kind else {
            return None;
        };
        let ExprKind::Binary(Binary::Modulo, x, y, ..) = &remainder.kind else {
            return None;
        };
        let local = |expr: &Expr| match expr.kind {
            ExprKind::Local(slot) if self.locals[slot] == Type::Int => Some(slot),
            _ => None,
        };
        let inputs = [local(a)?, local(b)?];
        if inputs != [local(x)?, local(y)?]
            || overwritten.is_some_and(|slot| inputs.contains(&slot))
            || [quotient, a, b]
                .into_iter()
                .all(|e| self.ranges.integer(e).is_some())
        {
            return None;
        }
        let [left, right] = inputs.map(|slot| self.borrow_slot(slot).operand);
        Some(self.divmod_words(&left, &right))
    }

    fn divmod_words(&mut self, left: &str, right: &str) -> [Value; 2] {
        let (small, wide, pack, done) = (self.label(), self.label(), self.label(), self.label());
        let tags = self.instruction(format!("and i64 {left}, {right}"));
        let tagged = self.instruction(format!("trunc i64 {tags} to i1"));
        let nonzero = self.instruction(format!("icmp ne i64 {right}, 1"));
        let fast = self.instruction(format!("and i1 {tagged}, {nonzero}"));
        self.branch(&fast, &small, &wide);

        self.start(&small);
        let x = self.instruction(format!("ashr i64 {left}, 1"));
        let y = self.instruction(format!("ashr i64 {right}, 1"));
        let q = self
            .body
            .small_division(Binary::FloorDivide, &x, &y, true, None);
        // MIN_SMALL // -1 fits i64 but needs a heap integer.
        let overflow = self.instruction(format!("icmp sgt i64 {q}, 4611686018427387903"));
        self.branch(&overflow, &wide, &pack);

        self.start(&pack);
        // Recover the signed remainder from the floor quotient. The product
        // differs from x by less than |y|, so two 63-bit inputs fit in i64.
        let product = self.instruction(format!("mul nsw i64 {q}, {y}"));
        let r = self.instruction(format!("sub nsw i64 {x}, {product}"));
        let immediate = [q, r].map(|raw| self.tag_small(&raw).operand);
        self.jump(&done);

        self.start(&wide);
        let fields = self.entry_alloca("[2 x i64]");
        self.checked_status(format!(
            "call i32 @imre_int_divmod(i64 {left}, i64 {right}, ptr {fields})"
        ));
        let pair = self.instruction(format!("load [2 x i64], ptr {fields}"));
        let words = [0, 1].map(|i| self.instruction(format!("extractvalue [2 x i64] {pair}, {i}")));
        let exit = self.body.current.clone();
        self.jump(&done);

        self.start(&done);
        [0, 1].map(|i| {
            let operand = self.instruction(format!(
                "phi i64 [{}, %{pack}], [{}, %{exit}]",
                immediate[i], words[i]
            ));
            self.unpack_word(operand, Type::Int)
        })
    }

    fn assign_divmod(&mut self, first: &Statement, second: &Statement) -> bool {
        if let (Statement::Assign(q, quotient), Statement::Assign(r, remainder)) = (first, second)
            && [*q, *r]
                .into_iter()
                .all(|slot| self.locals[slot] == Type::Int && self.owns_slot(slot))
            && let Some([a, b]) = self.integer_divmod(quotient, remainder, Some(*q))
        {
            self.store(*q, &a);
            self.store(*r, &b);
            return true;
        }
        false
    }

    fn fused_statements(&mut self, remaining: &[Statement]) -> usize {
        if self.plain_native {
            return 0;
        }
        let adjacent = self.fixed_item_group(remaining);
        if adjacent != 0 {
            return adjacent;
        }
        let grouped = self.integer_assignments(remaining);
        if grouped == 0
            && let [statement, next, ..] = remaining
            && (self.filter_row_parts(statement, next)
                || self.move_cleared_local(statement, next)
                || self.assign_divmod(statement, next)
                || self.append_pair(statement, next)
                || self.accumulate_pair(statement, next)
                || self.guarded_dict_update(statement, next)
                || self.insert_set_member(statement, next))
        {
            2
        } else {
            grouped
        }
    }
}
