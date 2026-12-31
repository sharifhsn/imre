use super::Emitter;
use crate::ir::{Binary, Builtin, DictEntry, Expr, ExprKind, ItemOrder, Statement, Type};
use crate::llvm::{Value, representation_kind};

/// Bare locals keep the dictionary and key stable between adjacent operations.
struct GuardedEntry {
    table: usize,
    key: usize,
    item: Type,
}

impl GuardedEntry {
    fn matches(&self, table: &Expr, key: &Expr) -> bool {
        (local(table), local(key)) == (Some(self.table), Some(self.key))
    }

    fn reads(&self, read: &Expr) -> bool {
        read.ty == self.item && read.subscripted_dict_locals() == Some((self.table, self.key))
    }
}

impl Emitter<'_, '_> {
    /// All reads of this local belong to adjacent lookup/store pairs
    /// with their own definition. Evaluate each fragment once, then load the bound
    /// dictionary and operands. No key owner needs to survive the update
    /// unless insertion gives it to the dictionary.
    pub(super) fn accumulate_pair(&mut self, first: &Statement, next: &Statement) -> bool {
        let (
            Statement::Assign(slot, expression),
            Statement::SetItem(ItemOrder::Assignment, table, key, value),
        ) = (first, next)
        else {
            return false;
        };
        if key.ty != Type::Str
            || local(key) != Some(*slot)
            || self.private_update_keys.get(*slot) != Some(&true)
            || !expression.is_string_concat()
        {
            return false;
        }
        let Some((op, default, delta)) =
            crate::integer_updates::dictionary_operands(table, key, value)
        else {
            return false;
        };
        let Some(operation) = self.int_item_operation(table.ty, key.ty, op) else {
            return false;
        };
        let parts = crate::llvm::concat_leaves(self, expression);
        if parts.len() != 2
            || parts
                .iter()
                .any(|part| self.ascii_index_literal(part).is_some())
        {
            return false;
        }
        let (pair, count, owners) = self.concat_parts(parts);
        debug_assert_eq!(count, 2);
        let table = self.operand(table);
        let default = self.operand(default);
        let delta = self.operand(delta);
        self.checked_line(format!(
            "call void @imre_dict_accumulate_pair(ptr {}, ptr {pair}, i64 {}, i64 {}, i32 {operation})",
            table.value.operand, default.value.operand, delta.value.operand
        ));
        self.release_operand(&delta);
        self.release_operand(&default);
        self.release_operand(&table);
        for owner in &owners {
            self.release_operand(owner);
        }
        true
    }

    /// These primitive operations have no exceptional edges on immediate
    /// inputs with immediate results. In particular a missing subscription
    /// must still take precedence over a failing RHS.
    pub(in crate::llvm) fn inert_integer_arithmetic(&self, expr: &Expr) -> bool {
        if self.ranges.integer(expr).is_none() {
            return false;
        }
        match &expr.kind {
            ExprKind::Int(_) | ExprKind::Local(_) => true,
            ExprKind::Binary(
                Binary::Add | Binary::Subtract | Binary::BitAnd | Binary::BitOr | Binary::BitXor,
                left,
                right,
                ..,
            ) => self.inert_integer_arithmetic(left) && self.inert_integer_arithmetic(right),
            _ => false,
        }
    }

    /// Emit a speculative order-preserving pop/add/store on an identical
    /// dictionary and key. Failure leaves the original statement untouched.
    pub(super) fn try_move_add(
        &mut self,
        table: &Expr,
        key: &Expr,
        value: &Expr,
    ) -> Option<String> {
        if self.uses_threads
            || self.module.types.mapping(table.ty) != Some((Type::Int, Type::Int))
            || !matches!(table.ty, Type::Dict(_))
            || key.ty != Type::Int
        {
            return None;
        }
        let ExprKind::Binary(Binary::Add, left, right, ..) = &value.kind else {
            return None;
        };
        let ExprKind::Builtin(Builtin::DictPop, args) = &left.kind else {
            return None;
        };
        let [dict, index] = args.as_slice() else {
            return None;
        };
        let (dictionary, k) = (local(table)?, local(key)?);
        if local(dict)? != dictionary || local(index)? != k || right.ty != Type::Int {
            return None;
        }
        let delta = match right.kind {
            ExprKind::Local(slot) => self.borrow_slot(slot),
            _ => crate::llvm::small(right.tagged_integer_literal()?),
        };
        let dict = self.borrow_slot(dictionary);
        let key = self.borrow_slot(k);
        let moved = self.instruction(format!(
            "call i1 @imre_dict_move_add(ptr {}, i64 {}, i64 {})",
            dict.operand, key.operand, delta.operand
        ));
        let slow = self.label();
        let done = self.label();
        self.branch(&moved, &done, &slow);
        self.start(&slow);
        Some(done)
    }

    fn guarded_set_slots(&self, test: &Expr, read: &Expr) -> Option<(usize, usize)> {
        if let ExprKind::Builtin(Builtin::DictContains, probes) = &test.kind
            && let [key, table] = probes.as_slice()
            && key.ty == Type::Int
            && matches!(table.ty, Type::Dict(_))
            && matches!(read.ty, Type::Set(_))
            && self.module.types.mapping(table.ty) == Some((key.ty, read.ty))
            && let ExprKind::Builtin(Builtin::DictGet, args) = &read.kind
            && let [dict, index] = args.as_slice()
            && let (Some(k), Some(d)) = (local(key), local(table))
            && (local(index), local(dict)) == (Some(k), Some(d))
        {
            return Some((d, k));
        }
        None
    }

    fn guarded_entry(&self, test: &Expr) -> Option<GuardedEntry> {
        let ExprKind::Builtin(Builtin::DictContains, probes) = &test.kind else {
            return None;
        };
        let [key, table] = probes.as_slice() else {
            return None;
        };
        let (key_type, item) = self.module.types.mapping(table.ty)?;
        let slot = local(key)?;
        // These keys have infallible hash and equality. A borrowed line
        // span does not carry the string handle needed for a lookup.
        (matches!(key.ty, Type::Str | Type::Int | Type::Bytes)
            && key.ty == key_type
            && !self.line_slots[slot])
            .then_some(GuardedEntry {
                table: local(table)?,
                key: slot,
                item,
            })
    }

    /// A successful membership test can lend the object to an immediate
    /// read. The caller must finish consuming it before any Python effects.
    pub(super) fn guarded_bucket(&mut self, test: &Expr, read: &Expr) -> Option<Value> {
        let entry = self.guarded_entry(test)?;
        if self.locals[entry.key] != Type::Int
            || !matches!(entry.item, Type::Set(_))
            || !entry.reads(read)
        {
            return None;
        }
        let key = self.borrow_slot(entry.key);
        let dict = self.borrow_slot(entry.table);
        let operand = self.instruction(format!(
            "call ptr @imre_dict_probe_object(ptr {}, i64 {})",
            dict.operand, key.operand
        ));
        Some(Value {
            ty: read.ty,
            operand,
            small_integer: false,
        })
    }

    /// For an immediate assignment, take one owned word on the hit edge.
    /// Presence is separate from the value (including zero and None).
    pub(super) fn guarded_read(
        &mut self,
        test: &Expr,
        yes: &[Statement],
        no: &[Statement],
    ) -> bool {
        let Some(entry) = self.guarded_entry(test) else {
            return false;
        };
        let [Statement::Assign(slot, read), rest @ ..] = yes else {
            return false;
        };
        if !entry.reads(read)
            || self.locals[*slot] != entry.item
            || self.borrowed_locals[*slot]
            || self.struct_locals[*slot]
            || self.line_slots[*slot]
            || self.forward_cursors.contains_key(slot)
        {
            return false;
        }
        let key = self.borrow_slot(entry.key);
        let dict = self.borrow_slot(entry.table);
        let word = self.key_word(&key);
        self.mapping_words = self.mapping_words.max(1);
        let hit = self.instruction(format!(
            "call i32 @imre_dict_try_get(ptr {}, i64 {word}, ptr %mapping_key_word)",
            dict.operand
        ));
        let bit = self.instruction(format!("icmp ne i32 {hit}, 0"));
        super::join::choose(
            self,
            Self::body,
            [(Some(bit), true), (None, false)],
            |code, bit, t, f| code.branch(&bit, t, f),
            |code, found| {
                if found {
                    let word = code.instruction("load i64, ptr %mapping_key_word");
                    let value = code.unpack_word(word, entry.item);
                    code.assign_native(*slot, value, false);
                    code.emit_block(rest);
                } else {
                    code.emit_block(no);
                }
            },
        );
        true
    }

    /// Share membership, insertion and update only when intervening operands
    /// cannot call Python, mutate the table or raise after initialization.
    pub(super) fn guarded_dict_update(&mut self, guard: &Statement, update: &Statement) -> bool {
        let Statement::If(test, yes, no) = guard else {
            return false;
        };
        let ExprKind::Unary(ruff_python_ast::UnaryOp::Not, test) = &test.kind else {
            return false;
        };
        let [Statement::SetItem(ItemOrder::Assignment, table, index, default)] = yes.as_slice()
        else {
            return false;
        };
        let Some(entry) = self.guarded_entry(test) else {
            return false;
        };
        if !no.is_empty() || !entry.matches(table, index) || default.ty != entry.item {
            return false;
        }
        let inert_float = |e: &Expr| {
            e.ty == Type::Float && matches!(e.kind, ExprKind::Local(_) | ExprKind::Float(_))
        };
        if let Statement::AugmentItem(table, index, Binary::Add, delta) = update
            && self.locals[entry.key] == Type::Str
            && entry.matches(table, index)
            && inert_float(default)
            && inert_float(delta)
        {
            let key = self.borrow_slot(entry.key);
            let dict = self.borrow_slot(entry.table);
            let word = self.key_word(&key);
            let initial = self.expr(default);
            let amount = self.expr(delta);
            self.checked_status(format!(
                "call i32 @imre_dict_add_float_default(ptr {}, i64 {word}, double {}, double {})",
                dict.operand, initial.operand, amount.operand
            ));
            return true;
        }
        if self.locals[entry.key] == Type::Int
            && let ExprKind::Set { element, values } = &default.kind
            && values.is_empty()
            && matches!(element, Type::Int | Type::Str | Type::Bytes)
            && let Statement::Expr(add) = update
            && let ExprKind::Builtin(Builtin::SetAdd, args) = &add.kind
            && let [bucket, item] = args.as_slice()
            && entry.reads(bucket)
            && let Some(v) = local(item)
            && item.ty == *element
        {
            let key = self.borrow_slot(entry.key);
            let dict = self.borrow_slot(entry.table);
            let item = self.borrow_slot(v);
            let word = self.key_word(&item);
            let kind = representation_kind(*element, &self.module.types);
            self.checked_status(format!(
                "call i32 @imre_dict_set_add(ptr {}, i64 {}, i32 {kind}, i64 {word})",
                dict.operand, key.operand
            ));
            return true;
        }
        false
    }

    /// Share the membership, insertion and read of an integer-keyed bucket.
    /// Bare locals are bound and cannot mutate the table or raise between probes.
    pub(super) fn insert_set_member(&mut self, guard: &Statement, update: &Statement) -> bool {
        if let Statement::If(test, yes, no) = guard
            && no.is_empty()
            && let ExprKind::Unary(ruff_python_ast::UnaryOp::Not, test) = &test.kind
            && let [Statement::SetItem(ItemOrder::Assignment, table, index, empty)] = yes.as_slice()
            && let ExprKind::Set { element, values } = &empty.kind
            && values.is_empty()
            && matches!(element, Type::Int | Type::Str | Type::Bytes)
            && let Statement::Expr(add) = update
            && let ExprKind::Builtin(Builtin::SetAdd, args) = &add.kind
            && let [bucket, item] = args.as_slice()
            && let Some(v) = local(item)
            && item.ty == *element
            && empty.ty == bucket.ty
            && let Some((d, k)) = self.guarded_set_slots(test, bucket)
            && (local(table), local(index)) == (Some(d), Some(k))
        {
            let key = self.borrow_slot(k);
            let dict = self.borrow_slot(d);
            let item = self.borrow_slot(v);
            let word = self.key_word(&item);
            let kind = representation_kind(*element, &self.module.types);
            self.checked_status(format!(
                "call i32 @imre_dict_set_add(ptr {}, i64 {}, i32 {kind}, i64 {word})",
                dict.operand, key.operand
            ));
            return true;
        }
        false
    }

    /// Borrow the original bounds and destination. Every expression in the
    /// Python body still runs in its original order.
    pub(super) fn reserve_range_keys(&mut self, slot: usize, args: &[Value]) {
        let table = self.borrow_slot(slot);
        self.line(format!(
            "call void @imre_dict_reserve_range(ptr {}, i64 {}, i64 {}, i64 {})",
            table.operand, args[0].operand, args[1].operand, args[2].operand
        ));
    }

    /// When the value is also immediate, fill the reserved integer prefix
    /// in insertion order. The original range loop resumes at the first
    /// uncommitted key. It still owns the interrupt check and loop else.
    pub(super) fn fill_range_keys(
        &mut self,
        body: &[Statement],
        table: usize,
        target: usize,
        cursor: usize,
        stop: usize,
    ) {
        let [Statement::SetItem(_, dict, key, value)] = body else {
            return;
        };
        if self.uses_threads
            || !self.module.source_frames.is_empty()
            || self.module.types.mapping(dict.ty) != Some((Type::Int, Type::Int))
            || local(key) != Some(target)
            || value.ty != Type::Int
        {
            return;
        }
        let constant = if local(value) == Some(target) {
            "0".to_owned()
        } else if let Some(n) = value.tagged_integer_literal() {
            crate::llvm::small(n).operand
        } else {
            return;
        };
        let owner = self.borrow_slot(table).operand;
        let first = self.borrow_slot(cursor).operand;
        let end = self.borrow_slot(stop).operand;
        let next = self.instruction(format!(
            "call i64 @imre_dict_fill_range(ptr {owner}, i64 {first}, i64 {end}, i64 {constant})"
        ));
        let changed = self.instruction(format!("icmp ne i64 {next}, 0"));
        self.when(&changed, |e| {
            let tagged = |operand| Value {
                operand,
                ty: Type::Int,
                small_integer: true,
            };
            let last = e.instruction(format!("sub nsw i64 {next}, 2"));
            e.store(target, &tagged(last));
            e.store(cursor, &tagged(next));
        });
    }

    pub(super) fn dictionary(&mut self, ty: Type, entries: &[DictEntry]) -> Value {
        let (key, item) = self
            .module
            .types
            .mapping(ty)
            .expect("checked dictionary layout");
        let value = Value {
            ty,
            operand: self.instruction(format!(
                "call ptr @imre_dict_new(i32 {}, i32 {})",
                representation_kind(key, &self.module.types),
                representation_kind(item, &self.module.types),
            )),
            small_integer: false,
        };
        let dict = self.owned(value);
        for entry in entries {
            let key = self.operand(entry.key.as_ref().expect("explicit dictionary entry"));
            let value = self.operand(&entry.value);
            self.set_item(&dict, &key.value, &value.value, false);
            self.release_operand(&value);
            self.release_operand(&key);
        }
        dict
    }
}

/// A complete indexed pull followed by one update and no other effects.
struct Histogram<'a> {
    key: usize,
    source: usize,
    cursor: usize,
    table: usize,
    default: Option<&'a Expr>,
    delta: &'a Expr,
}

fn local(expr: &Expr) -> Option<usize> {
    match expr.kind {
        ExprKind::Local(slot) => Some(slot),
        _ => None,
    }
}

impl<'a> Histogram<'a> {
    fn recognize(test: &Expr, body: &'a [Statement]) -> Option<Self> {
        let [
            Statement::Assign(key, item),
            Statement::Assign(cursor, next),
            update,
        ] = body
        else {
            return None;
        };
        let ExprKind::Builtin(read, ops) = &item.kind else {
            return None;
        };
        let [list, index] = ops.as_slice() else {
            return None;
        };
        let source = local(list)?;
        match (read, item.ty, list.ty) {
            (Builtin::SequenceGetInBounds, Type::Str, Type::List(_))
            | (Builtin::ListGet(None), Type::Int, Type::ListInt) => {}
            _ => return None,
        }
        if local(index) != Some(*cursor)
            || !test.tests_index_before_len(source, *cursor)
            || next.local_integer_offset() != Some((*cursor, 1))
        {
            return None;
        }
        let (table, at, default, delta) = match update {
            Statement::AugmentItem(dict, at, Binary::Add, delta) => (dict, at, None, delta),
            Statement::SetItem(ItemOrder::Assignment, dict, at, value) => {
                let (Binary::Add, default, delta) =
                    crate::integer_updates::dictionary_operands(dict, at, value)?
                else {
                    return None;
                };
                (dict, at, Some(default), delta)
            }
            _ => return None,
        };
        // Local reads here are definitely bound. Neither operand may call
        // Python, raise, or observe the cursor advancing during the pass.
        let invariant = |expr: &Expr| {
            expr.ty == Type::Int
                && (expr.tagged_integer_literal().is_some()
                    || local(expr).is_some_and(|slot| slot != *cursor))
        };
        if !matches!(
            (table.ty, item.ty),
            (Type::Dict(_), Type::Str) | (Type::ListInt, Type::Int)
        ) || local(at)? != *key
            || !invariant(delta)
            || default.is_some_and(|value| !invariant(value))
        {
            return None;
        }
        Some(Self {
            key: *key,
            source,
            cursor: *cursor,
            table: local(table)?,
            default,
            delta,
        })
    }
}

impl Emitter<'_, '_> {
    fn histogram_operands(&mut self, plan: &Histogram<'_>) -> (String, String, String) {
        let mut argument = |expr: &Expr| match local(expr) {
            Some(slot) => self.borrow_slot(slot).operand,
            None => super::small(expr.tagged_integer_literal().unwrap()).operand,
        };
        let delta = argument(plan.delta);
        let default = plan.default.map(argument).unwrap_or_else(|| "0".into());
        let table = self.borrow_slot(plan.table).operand;
        (table, default, delta)
    }

    /// Hoist repeated updates only when an entire pass has no other effects.
    /// The runtime checks for list aliases and validates every result before
    /// committing. A zero response leaves the original range untouched.
    pub(super) fn repeated_indexed_add(
        &mut self,
        body: &[Statement],
        target: usize,
        cursor: usize,
        stop: usize,
    ) {
        let [Statement::Scope { body, clear }] = body else {
            return;
        };
        let [
            Statement::Assign(source, indices),
            Statement::Assign(index, zero),
            Statement::While(test, inner, otherwise),
        ] = body.as_slice()
        else {
            return;
        };
        let ExprKind::Local(list) = indices.kind else {
            return;
        };
        let Some(plan) = Histogram::recognize(test, inner) else {
            return;
        };
        if indices.ty != Type::ListInt
            || self.locals[plan.table] != Type::ListInt
            || plan.default.is_some()
            || list == plan.table
            || plan.source != *source
            || plan.cursor != *index
            || clear.as_slice() != [*source, *index]
            || zero.tagged_integer_literal() != Some(0)
            || !otherwise.is_empty()
            || target == plan.key
            || local(plan.delta).is_some_and(|slot| slot == plan.key || slot == target)
            || !self.owns_slot(target)
            || !self.owns_slot(plan.key)
            || self.uses_threads
            || !self.module.source_frames.is_empty()
        {
            return;
        }

        let (table, _, delta) = self.histogram_operands(&plan);
        let keys = self.borrow_slot(list).operand;
        let first = self.borrow_slot(cursor).operand;
        let bound = self.borrow_slot(stop).operand;
        let last = self.instruction(format!(
            "call i64 @imre_list_repeat_add(ptr {table}, ptr {keys}, i64 {first}, i64 {bound}, i64 {delta})"
        ));
        let done = self.instruction(format!("icmp ne i64 {last}, 0"));
        self.when(&done, |e| {
            e.store(
                plan.key,
                &Value {
                    ty: Type::Int,
                    operand: last,
                    small_integer: true,
                },
            );
            // A successful nonempty unit range has a tagged stop and stop - 1.
            let end = e.instruction(format!("sub nsw i64 {bound}, 2"));
            e.store(
                target,
                &Value {
                    ty: Type::Int,
                    operand: end,
                    small_integer: true,
                },
            );
            e.store(
                cursor,
                &Value {
                    ty: Type::Int,
                    operand: bound,
                    small_integer: true,
                },
            );
        });
    }

    /// Fuse an unobserved whitespace split into its sole counting loop. The
    /// helper publishes a prefix in order. On an interrupt, a missing key or
    /// integer promotion, materialize the private split and resume *after*
    /// those writes. The original read and update produce any exception.
    pub(super) fn split_histogram(&mut self, statements: &[Statement], clear: &[usize]) -> bool {
        let [
            Statement::Assign(source, split),
            Statement::Assign(cursor, zero),
            Statement::While(test, body, otherwise),
        ] = statements
        else {
            return false;
        };
        let ExprKind::Builtin(Builtin::Split, args) = &split.kind else {
            return false;
        };
        let [line] = args.as_slice() else {
            return false;
        };
        let Some(slot) = local(line) else {
            return false;
        };
        let Some(plan) = Histogram::recognize(test, body) else {
            return false;
        };
        if !otherwise.is_empty()
            || clear != [*source, *cursor]
            || zero.tagged_integer_literal() != Some(0)
            || plan.source != *source
            || plan.cursor != *cursor
            || self.module.types.mapping(self.locals[plan.table]) != Some((Type::Str, Type::Int))
            || self.uses_threads
            || !self.module.source_frames.is_empty()
            || line.ty != Type::Str
            || slot == plan.key
            || self.line_slots[slot]
            || !self.owns_slot(plan.key)
        {
            return false;
        }

        let (table, default, delta) = self.histogram_operands(&plan);
        let text = self.borrow_slot(slot).operand;
        // An augmented assignment reads the target once. The get-and-store
        // form reads it twice. Any other use, even in an enclosing handler,
        // needs the last successfully pulled string on a partial return.
        let update_reads = 1 + usize::from(plan.default.is_some());
        let out = (self.integer_loop_reads.get(plan.key) != Some(&update_reads))
            .then(|| self.entry_alloca("ptr"));
        let destination = out.as_deref().unwrap_or("null");
        let start = self.instruction(format!(
            "call i64 @imre_dict_split_prefix(ptr {table}, ptr {text}, i64 {default}, i64 {delta}, ptr {destination})"
        ));
        if let Some(out) = out {
            let last = self.instruction(format!("load ptr, ptr {out}"));
            let consumed = self.instruction(format!("icmp ne ptr {last}, null"));
            self.when(&consumed, |e| {
                e.store(
                    plan.key,
                    &Value {
                        ty: Type::Str,
                        operand: last,
                        small_integer: false,
                    },
                );
            });
        }
        let [complete, resume, done] = std::array::from_fn(|_| self.label());
        let finished = self.instruction(format!("icmp eq i64 {start}, 0"));
        self.body
            .conditional(&finished, &complete, &resume, Some(true));
        self.start(&complete);
        self.check_interrupt();
        self.jump(&done);

        self.start(&resume);
        self.push_slot_cleanup(clear);
        self.emit_statement(&statements[0]);
        self.store(
            *cursor,
            &Value {
                ty: Type::Int,
                operand: start,
                small_integer: true,
            },
        );
        self.emit_statement(&statements[2]);
        self.finish_scope(clear);
        self.jump_open(&done);
        self.start(&done);
        true
    }

    pub(super) fn histogram_prefix(&mut self, test: &Expr, body: &[Statement], repeat: &str) {
        let Some(plan) = Histogram::recognize(test, body) else {
            return;
        };
        if self.module.types.mapping(self.locals[plan.table]) != Some((Type::Str, Type::Int)) {
            return;
        }
        let (table, default, delta) = self.histogram_operands(&plan);
        let list = self.borrow_slot(plan.source).operand;
        let cursor = self.borrow_slot(plan.cursor).operand;
        let last = self.instruction(format!(
            "call i64 @imre_dict_count_strings(ptr {table}, ptr {list}, i64 {cursor}, i64 {default}, i64 {delta})"
        ));
        let progress = self.instruction(format!("icmp ne i64 {last}, 0"));
        self.when(&progress, |e| {
            // The helper has no observable exits during a successful prefix.
            // Publish its final key and next cursor before checking for a
            // signal, exception, or loop exhaustion in the ordinary loop.
            e.store(
                plan.cursor,
                &Value {
                    ty: Type::Int,
                    operand: last,
                    small_integer: true,
                },
            );
            e.emit_statement(&body[0]);
            e.emit_statement(&body[1]);
            e.jump(repeat);
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_consume_keys_with_no_other_reads() {
        let source = r#"
def update(d: dict[str, int], n: int) -> None:
    for i in range(n):
        k = "abc" + str(i % 9)
        d[k] = d.get(k, 0) + 2
"#;
        for (program, fused) in [
            (source.to_string(), true),
            (source.replace("+ 2", "- 2"), true),
            (source.replace("+ 2", "+ 2\n        print(k)"), false),
            (source.replace("d.get(k,", "d.get('z',"), false),
            (source.replace("+ 2", "+ len(k)"), false),
            (source.replace("d[k] =", "d[k + 'x'] ="), false),
            // Two writes and four reads, but an observation outside a pair.
            (
                source.replace("range(n)", "range(3)")
                    + "    print(k)\n    k = 'again'\n    print(k)\n",
                false,
            ),
        ] {
            let llvm = crate::compile(&program, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call void @imre_dict_accumulate_pair("),
                fused,
                "{program}"
            );
        }
    }

    #[test]
    fn take_an_owned_word_only_for_an_immediate_matching_guarded_read() {
        let src = "def check(d: dict[str, tuple[str, str]], k: str, other: str) -> None:\n    if k in d:\n        v = d[k]\n        print(v[0], v[1])\n    else:\n        print(other)\n";
        for (source, plain_native, fused) in [
            (src.to_owned(), false, true),
            (src.to_owned(), true, false),
            (src.replace("v = d[k]", "v = d[other]"), false, false),
            (
                src.replace("v = d[k]", "d.clear()\n        v = d[k]"),
                false,
                false,
            ),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&source, &opts).unwrap();
            assert_eq!(
                llvm.contains("call i32 @imre_dict_try_get("),
                fused,
                "{source}"
            );
            if fused {
                assert!(!llvm.contains("call i32 @imre_dict_contains("));
                assert!(!llvm.contains("call i64 @imre_dict_get("));
            }
        }
    }

    #[test]
    fn combine_only_matching_pure_float_updates() {
        let src = "def add(d: dict[str, float], k: str, other: str, v: float) -> None:\n    if k not in d:\n        d[k] = 0.0\n    d[k] += v\n";
        for (source, plain_native, fused) in [
            (src.to_owned(), false, true),
            (
                src.replace("0.0", "v").replace("+= v", "+= 1.0"),
                false,
                true,
            ),
            (src.to_owned(), true, false),
            (src.replace("d[k] =", "d[other] ="), false, false),
            (src.replace("d[k] +=", "d[other] +="), false, false),
            (src.replace("+= v", "+= 1.0 / v"), false, false),
            (src.replace("0.0", "1.0 / v"), false, false),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&source, &opts).unwrap();
            assert_eq!(
                llvm.contains("call i32 @imre_dict_add_float_default("),
                fused,
                "{source}"
            );
            if fused {
                assert!(!llvm.contains("call i32 @imre_dict_contains("));
                assert!(!llvm.contains("call i64 @imre_dict_get("));
                assert!(!llvm.contains("call i32 @imre_dict_set("));
            }
        }
    }

    #[test]
    fn snapshot_only_an_immediately_guarded_bucket() {
        let src = "def visit(d: dict[int, set[int]], k: int, v: int) -> None:\n    if k in d:\n        for n in sorted(d[k]):\n            print(n)\n";
        for (source, plain_native, guarded) in [
            (src.to_owned(), false, true),
            (src.to_owned(), true, false),
            (src.replace("d[k]", "d[v]"), false, false),
            (
                src.replace("for n in", "del d[k]\n        for n in"),
                false,
                false,
            ),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&source, &opts).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_dict_probe_object("),
                guarded,
                "{source}"
            );
            if guarded {
                assert!(llvm.contains("call ptr @imre_set_sorted_snapshot("));
                assert!(!llvm.contains("call i64 @imre_dict_get("));
            }
        }
    }

    #[test]
    fn combine_only_matching_pure_set_updates() {
        let src = "def add(d: dict[int, set[int]], k: int, v: int) -> None:\n    if k not in d:\n        d[k] = set()\n    d[k].add(v)\n";
        for (source, plain_native, combined) in [
            (src.to_owned(), false, true),
            (src.to_owned(), true, false),
            (src.replace("d[k] =", "d[v] ="), false, false),
            (src.replace("d[k].add", "d[v].add"), false, false),
            (src.replace(".add(v)", ".add(1 // v)"), false, false),
            (src.replace("set()", "{k}"), false, false),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&source, &opts).unwrap();
            assert_eq!(
                llvm.contains("call i32 @imre_dict_set_add("),
                combined,
                "{source}"
            );
        }
    }

    #[test]
    fn fill_integer_ranges_only_for_exact_stores() {
        for (args, store, filled) in [
            ("n", "d[i] = i", true),
            ("-12, n", "d[i] = -11", true),
            ("n", "d[i + 1] = i", false),
            ("n", "d[i] = i + 1", false),
            ("n", "d[i] = n", false),
            ("n", "d[i] = i\n        print(i)", false),
            ("0, n, 2", "d[i] = i", false),
        ] {
            let source = format!(
                "def fill(d: dict[int, int], n: int) -> None:\n    for i in range({args}):\n        {store}\n"
            );
            let ir = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                ir.contains("call i64 @imre_dict_fill_range("),
                filled,
                "{source}"
            );
        }
    }

    #[test]
    fn reserve_distinct_range_keys_only() {
        for (store, hint) in [
            ("d[i] = i", true),
            ("d[i + 5] = 1", true),
            ("k = i\n        d[k] = i", true),
            ("k = i - 1\n        v = 2 * i\n        d[k - v] = v", true),
            ("d[key(i)] = 2 * i", true),
            ("k = key(1)\n        d[k] = i", false),
            ("k = i\n        d[i - k] = i", false),
            ("d[i] = effect(i)", false),
            ("d = {}\n        d[i] = i", false),
            ("if i > 4:\n            d[i] = i", false),
            ("d[i % 4] = i", false),
            ("d[i] = d.pop(i)", false),
        ] {
            let source = format!(
                "def key(x: int) -> int:\n    return 2 * x - 1\n\
                def effect(x: int) -> int:\n    print(x)\n    return x\n\
                def fill(d: dict[int, int], n: int) -> None:\n    for i in range(n, 0, -2):\n        {store}\n"
            );
            let ir = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                ir.contains("call void @imre_dict_reserve_range"),
                hint,
                "{store}"
            );
        }
        let source = "def build(n: int) -> dict[int, int]:\n    return {i: i for i in range(n)}\n";
        for plain_native in [false, true] {
            let options = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let ir = crate::compile(source, &options).unwrap();
            assert_eq!(
                ir.contains("call void @imre_dict_reserve_range"),
                !plain_native
            );
        }
    }

    #[test]
    fn reserve_counted_loops_only_for_stable_bounds_and_distinct_steps() {
        for (guard, update, hint) in [
            ("i < n", "i += 1", true),
            ("i > n", "i -= 3", true),
            ("n > i", "i += 2", true),
            ("-70 < i", "i -= 3", true),
            ("i < n", "i -= 1", false),
            ("i < n", "n -= 1\n        i += 1", false),
            ("i < n", "i = n", false),
        ] {
            let source = format!(
                "def fill(d: dict[int, int], i: int, n: int) -> None:\n    while {guard}:\n        d[i] = i\n        {update}\n"
            );
            let ir = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                ir.contains("call void @imre_dict_reserve_range"),
                hint,
                "{guard} {update}"
            );
        }
    }

    #[test]
    fn split_histograms_keep_the_scalar_continuation() {
        let source = "def count(text: str, d: dict[str, int]) -> None:\n    for key in text.split():\n        d[key] = d.get(key, 0) + 1\n";
        for (program, plain_native, fused) in [
            (source.to_owned(), false, true),
            (source.to_owned(), true, false),
            (source.replace("key", "text"), false, false),
            (source.replace("split()", "split(' ')"), false, false),
            (source.replace(" + 1", " + len(key)"), false, false),
        ] {
            let opts = crate::CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = crate::compile(&program, &opts).unwrap();
            assert_eq!(
                llvm.contains("call i64 @imre_dict_split_prefix("),
                fused,
                "{program}"
            );
            if fused {
                assert!(llvm.contains("call ptr @imre_str_split_whitespace("));
                assert!(llvm.contains("call void @imre_dict_accumulate_default("));
            }
        }
    }

    #[test]
    fn only_materialize_a_split_target_with_another_reader() {
        for update in ["d[key] = d.get(key, 0) + 1", "d[key] += 1"] {
            for (end, dead) in [("pass", true), ("print(key)", false)] {
                let program = format!(
                    "def count(text: str, d: dict[str, int]) -> None:
    key = 'initial'
    for key in text.split():
        {update}
    {end}
"
                );
                let llvm = crate::compile(&program, &crate::CompileOptions::default()).unwrap();
                let call = llvm
                    .lines()
                    .find(|line| line.contains("call i64 @imre_dict_split_prefix("))
                    .expect("fused whitespace histogram");
                assert_eq!(call.contains(", ptr null)"), dead, "{program}\n{call}");
            }
        }
    }

    #[test]
    fn histograms_batch_only_invariant_increments() {
        for (update, fused) in [
            ("counts[k] += 1", true),
            ("counts[k] = counts.get(k, 0) + delta", true),
            ("counts[k] = counts.get(k, 0) + len(k)", false),
            ("counts[k] += delta\n        words.pop()", false),
            ("counts[k] = counts.get('alternate', 0) + 1", false),
        ] {
            let source = format!(
                "def count(words: list[str], counts: dict[str, int], delta: int) -> None:\n    for k in words:\n        {update}\n"
            );
            let llvm = crate::compile(&source, &crate::CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call i64 @imre_dict_count_strings("),
                fused,
                "{update}"
            );
        }
    }
}
