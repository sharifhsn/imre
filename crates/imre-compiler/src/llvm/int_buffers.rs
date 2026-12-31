//! Borrow the backing storage of stable integer-list parameters during loops
//! that only read or overwrite integer elements. Aliases keep seeing each store.
pub(super) mod calls;
use super::*;
use std::collections::BTreeSet;

/// A fresh local integer list can keep its backing buffer across calls when its
/// only observed uses are scalar reads, overwrites, or length checks.
pub(super) fn fixed_locals(f: &Function, plans: &calls::Plans) -> Vec<bool> {
    let mut starts = HashSet::new();
    let mut fixed = vec![false; f.locals.len()];
    for statement in &f.body {
        if let Statement::Assign(slot, value) = statement
            && value.ty == Type::ListInt
            && matches!(
                value.kind,
                ExprKind::List(_) | ExprKind::Binary(Binary::Multiply, ..)
            )
            && !f.params.contains(slot)
        {
            starts.insert(std::ptr::from_ref(value));
            fixed[*slot] = true;
        }
    }
    if starts.is_empty() {
        return fixed;
    }
    let changed = borrows::written_except(f, |value| starts.contains(&std::ptr::from_ref(value)));
    let mut uses = vec![0_isize; f.locals.len()];
    // Returning the owner at the very end cannot invalidate any earlier
    // view. Keep treating returns inside try/finally as escapes.
    if let Some(Statement::Return(Expr {
        kind: ExprKind::Local(slot),
        ..
    })) = f.body.last()
    {
        uses[*slot] -= 1;
    }
    ir::walk_statements(&f.body, &mut |s| {
        let receiver = match s {
            Statement::SetItem(_, receiver, _, _) => receiver,
            Statement::AugmentItem(receiver, index, op, rhs)
                if scalar_update(receiver, index, *op, rhs) =>
            {
                receiver
            }
            _ => return,
        };
        if let ExprKind::Local(slot) = receiver.kind {
            uses[slot] -= 1;
        }
    });
    ir::walk_expressions(&f.body, &mut |value| match &value.kind {
        ExprKind::Local(slot) => uses[*slot] += 1,
        ExprKind::Call(id, args) => {
            if let Some(plan) = plans.get(id) {
                for &(position, _) in plan {
                    if let ExprKind::Local(slot) = args.values[args.order[position]].kind {
                        uses[slot] -= 1;
                    }
                }
            }
        }
        ExprKind::Builtin(Builtin::ListGet(_) | Builtin::Len | Builtin::Bool, args) => {
            if let Some(Expr {
                kind: ExprKind::Local(slot),
                ..
            }) = args.first()
            {
                uses[*slot] -= 1;
            }
        }
        _ => {}
    });
    for (slot, fixed) in fixed.iter_mut().enumerate() {
        *fixed &= !changed[slot] && uses[slot] == 0;
    }
    fixed
}

fn scalar(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_) => matches!(e.ty, Type::Int | Type::Bool | Type::ListInt),
        ExprKind::Int(_) | ExprKind::Bool(_) => true,
        ExprKind::Binary(_, a, b, ..) => {
            a.ty == Type::Int && b.ty == Type::Int && scalar(a) && scalar(b)
        }
        // Direct scalar fields are initialized loads, never Python properties.
        ExprKind::Field(receiver, _) => {
            matches!(e.ty, Type::Int | Type::Bool)
                && matches!(receiver.kind, ExprKind::Local(_))
                && matches!(receiver.ty, Type::Class(_))
        }
        ExprKind::Unary(_, v) => scalar(v),
        ExprKind::Boolean(_, args) => args.iter().all(scalar),
        ExprKind::Compare(args, ops) => {
            !Compare::has_identity_or_membership(ops) && args.iter().all(scalar)
        }
        ExprKind::Builtin(Builtin::ListGet(_) | Builtin::Len | Builtin::Bool, args) => {
            args.iter().all(scalar)
        }
        _ => false,
    }
}

/// A checked integer load followed by a non-dispatching integer operation
/// preserves the storage and any aliases, even for a heap-sized result.
fn scalar_update(receiver: &Expr, index: &Expr, op: Binary, rhs: &Expr) -> bool {
    receiver.ty == Type::ListInt
        && matches!(receiver.kind, ExprKind::Local(_))
        && index.ty == Type::Int
        && rhs.ty == Type::Int
        && matches!(
            op,
            Binary::Add
                | Binary::Subtract
                | Binary::Multiply
                | Binary::BitAnd
                | Binary::BitOr
                | Binary::BitXor
        )
        && scalar(index)
        && scalar(rhs)
}

fn updates(emit: &Emitter<'_, '_>, st: &Statement, targets: &mut BTreeSet<usize>) -> bool {
    match st {
        Statement::SetItem(_, receiver, index, item) => {
            let ExprKind::Local(slot) = receiver.kind else {
                return false;
            };
            let ExprKind::Builtin(Builtin::ListGet(_), args) = &item.kind else {
                return false;
            };
            let [source, from] = args.as_slice() else {
                return false;
            };
            if receiver.ty != Type::ListInt
                || !emit.borrowed_params[slot]
                || !matches!(source.kind, ExprKind::Local(s) if s == slot)
                || ![index, from].into_iter().all(|e| {
                    matches!(e.kind, ExprKind::Int(_) | ExprKind::Local(_))
                        && emit.nonnegative_index(e)
                })
            {
                return false;
            }
            targets.insert(slot);
            true
        }
        Statement::AugmentItem(receiver, index, op, rhs) => {
            let ExprKind::Local(slot) = receiver.kind else {
                return false;
            };
            if !emit.borrowed_params[slot] || !scalar_update(receiver, index, *op, rhs) {
                return false;
            }
            targets.insert(slot);
            true
        }
        Statement::Assign(slot, v) => {
            matches!(emit.locals[*slot], Type::Int | Type::Bool) && scalar(v)
        }
        Statement::While(test, a, b) | Statement::If(test, a, b) => {
            scalar(test) && a.iter().chain(b).all(|s| updates(emit, s, targets))
        }
        Statement::Break | Statement::Continue | Statement::Exhaust => true,
        _ => false,
    }
}

impl Emitter<'_, '_> {
    /// Hoist the length and storage of repeatedly indexed record fields.
    /// Admit only straight-line, exact scalar calculations. In particular
    /// no method call, store through an alias, handler or finalizer can resize
    /// the array between accesses. Each subscript still checks its own index.
    pub(super) fn enter_integer_fields(&mut self, f: &Function) {
        if self.plain_native
            || self.uses_threads
            || (!self.module.source_frames.is_empty() && !self.active_frames)
            || !f
                .params
                .iter()
                .any(|&s| matches!(f.locals[s], Type::Class(_)))
            || !f.body.iter().all(|s| {
                let value = match s {
                    Statement::Assign(slot, v)
                        if matches!(f.locals[*slot], Type::Int | Type::Bool) =>
                    {
                        v
                    }
                    // An exact integer slot cannot alias an integer
                    // list field. Restrict the receiver to a direct local.
                    Statement::AugmentField(receiver, field, _, v)
                        if matches!(receiver.kind, ExprKind::Local(_))
                            && matches!(receiver.ty, Type::Class(class)
                                if self.module.class_fields[class][*field] == Type::Int)
                            && v.ty == Type::Int =>
                    {
                        v
                    }
                    Statement::Return(v) if matches!(v.kind, ExprKind::None) => return true,
                    Statement::Return(v) => v,
                    _ => return false,
                };
                matches!(value.ty, Type::Int | Type::Bool)
                    && (scalar(value) || read_only_integer(value))
            })
        {
            return;
        }
        let mut reads = BTreeMap::<_, usize>::new();
        ir::walk_expressions(&f.body, &mut |e| {
            if let ExprKind::Builtin(Builtin::ListGet(_), args) = &e.kind
                && let [receiver, _] = args.as_slice()
                && let Some((slot, field)) = integer_field(receiver)
                && self.borrowed_params[slot]
            {
                *reads.entry((slot, field)).or_default() += 1;
            }
        });
        for ((slot, field), count) in reads {
            if count < 2 {
                continue;
            }
            let record = self.borrow_slot(slot);
            let address = self.field_pointer(&record, field);
            let list = self.field_value(&address, Type::ListInt);
            let length = self.container_length(&list);
            let len = self.index_word(&length, true);
            let data = self.instruction(format!(
                "call ptr @imre_list_data_readonly(ptr {})",
                list.operand
            ));
            self.int_field_buffers.insert((slot, field), (data, len));
        }
    }

    pub(super) fn integer_view(&self, receiver: &Expr) -> Option<(String, String)> {
        match receiver.kind {
            ExprKind::Local(slot) => self.int_buffers.get(&slot),
            _ => self.int_field_buffers.get(&integer_field(receiver)?),
        }
        .cloned()
    }

    /// After the last resize or call, root each stable list once for a
    /// scalar loop and its surrounding reads and writes. Parameters may alias:
    /// the view caches addresses and bounds, never element values.
    pub(super) fn int_buffer_region(
        &self,
        f: &Function,
        body: &[Statement],
    ) -> Option<(usize, BTreeSet<usize>)> {
        fn fixed_region(s: &Statement, types: &[Type]) -> bool {
            match s {
                Statement::Assign(slot, value) => {
                    matches!(types[*slot], Type::Int | Type::Bool) && scalar(value)
                }
                Statement::SetItem(_, receiver, index, value) => {
                    matches!(receiver.kind, ExprKind::Local(_))
                        && receiver.ty == Type::ListInt
                        && scalar(index)
                        && scalar(value)
                }
                Statement::AugmentItem(receiver, index, op, rhs) => {
                    scalar_update(receiver, index, *op, rhs)
                }
                Statement::If(test, yes, no) | Statement::While(test, yes, no) => {
                    scalar(test) && yes.iter().chain(no).all(|s| fixed_region(s, types))
                }
                Statement::Return(value) => scalar(value) || matches!(value.kind, ExprKind::None),
                Statement::Break | Statement::Continue | Statement::Exhaust => true,
                _ => false,
            }
        }
        let start = body
            .iter()
            .rposition(|s| !fixed_region(s, &f.locals))
            .map_or(0, |i| i + 1);
        let tail = &body[start..];
        let mut has_loop = false;
        ir::walk_statements(tail, &mut |s| has_loop |= matches!(s, Statement::While(..)));
        if !has_loop {
            return None;
        }
        let mut slots = BTreeSet::new();
        ir::walk_expressions(tail, &mut |e| {
            if let ExprKind::Local(slot) = e.kind
                && e.ty == Type::ListInt
            {
                slots.insert(slot);
            }
        });
        // A direct field capture immediately before the scalar tail has
        // already completed on every incoming edge. The tail can neither
        // rebind the local nor resize its buffer. Require that it is the
        // only list used there, so every overwrite uses the same view.
        let captured = !self.plain_native
            && !self.uses_threads
            && !self.has_extensions
            && self.module.source_frames.is_empty()
            && slots.len() == 1
            && matches!(body[..start].last(), Some(Statement::Assign(slot, value))
                if slots.contains(slot) && integer_field(value).is_some());
        if !captured {
            slots.retain(|slot| self.borrowed_params[*slot]);
        }
        (!slots.is_empty()).then_some((start, slots))
    }

    pub(super) fn enter_int_buffer_region(&mut self, slots: BTreeSet<usize>) {
        for slot in slots {
            let list = self.borrow_slot(slot);
            self.remember_int_buffer(slot, &list);
            self.fixed_int_lists[slot] = true;
        }
    }

    /// Consecutive indexed reads and overwrites do not resize a list. Take
    /// each view only at its first access, then forget it before a call, an
    /// aliasing append, or any other operation outside the group. Two slots
    /// can name the same list, so never cache an element across a store.
    pub(super) fn fixed_item_group(&mut self, statements: &[Statement]) -> usize {
        if self.plain_native
            || self.uses_threads
            || self.has_extensions
            || !self.int_buffers.is_empty()
            || statements.len() < 3
        {
            return 0;
        }
        let access = |stmt: &Statement| {
            let (receiver, index, write) = match stmt {
                Statement::Assign(_, value) => {
                    // A whole-program value bound narrows the result, not
                    // the legal indices or the lifetime of the backing store.
                    let ExprKind::Builtin(
                        Builtin::ListGet(_) | Builtin::ListGetBounded { .. },
                        args,
                    ) = &value.kind
                    else {
                        return None;
                    };
                    let [receiver, index] = args.as_slice() else {
                        return None;
                    };
                    (receiver, index, false)
                }
                Statement::SetItem(_, receiver, index, value)
                    if value.ty == Type::Int
                        && matches!(value.kind, ExprKind::Int(_) | ExprKind::Local(_)) =>
                {
                    (receiver, index, true)
                }
                _ => return None,
            };
            let ExprKind::Local(slot) = receiver.kind else {
                return None;
            };
            (receiver.ty == Type::ListInt
                && index.ty == Type::Int
                && matches!(index.kind, ExprKind::Int(_) | ExprKind::Local(_)))
            .then_some((slot, write))
        };
        // Bound lookahead even for generated straight-line code.
        let mut slots = BTreeMap::new();
        let mut writes = 0;
        let mut len = 0;
        for (index, (slot, write)) in statements.iter().take(16).map_while(access).enumerate() {
            if self.fixed_int_lists[slot] {
                break;
            }
            let (_, count) = slots.entry(slot).or_insert((index, 0));
            *count += 1;
            writes += usize::from(write);
            len += 1;
        }
        if len < 3 || writes < 2 || slots.values().any(|&(_, n)| n < 2) {
            return 0;
        }
        for (index, stmt) in statements[..len].iter().enumerate() {
            if self.body.terminated {
                break;
            }
            let (slot, _) = access(stmt).unwrap();
            if slots[&slot].0 == index {
                let list = self.borrow_slot(slot);
                self.remember_int_buffer(slot, &list);
                self.fixed_int_lists[slot] = true;
            }
            self.emit_statement(stmt);
        }
        for slot in slots.into_keys() {
            self.fixed_int_lists[slot] = false;
            self.int_buffers.remove(&slot);
        }
        len
    }

    /// Return the stable backing storage selected for a local integer list.
    pub(super) fn fixed_int_buffer_slot(&self, source: &Expr) -> Option<usize> {
        match source.kind {
            ExprKind::Local(slot)
                if self.fixed_int_lists[slot] && self.int_buffers.contains_key(&slot) =>
            {
                Some(slot)
            }
            _ => None,
        }
    }

    pub(super) fn remember_int_buffer(&mut self, slot: usize, list: &Value) {
        let count = self.entry_alloca("i64");
        let data = self.instruction(format!(
            "call ptr @imre_list_update_view(ptr {}, ptr {count})",
            list.operand
        ));
        let len = self.instruction(format!("load i64, ptr {count}"));
        self.int_buffers.insert(slot, (data, len));
    }

    /// Defer the literal part of a stable subscript to the bounds check.
    /// Neither a direct integer local nor a literal can call Python. Keep
    /// the usual expression whenever the receiver has no fixed view.
    pub(super) fn view_index<'a>(&self, index: &'a Expr, fixed: bool) -> (&'a Expr, i64) {
        let ordinary = (index, 0);
        if !fixed || self.plain_native || self.uses_threads || index.ty != Type::Int {
            return ordinary;
        }
        let ExprKind::Binary(op, left, right, ..) = &index.kind else {
            return ordinary;
        };
        let (local, delta) = match op {
            Binary::Add if matches!(right.kind, ExprKind::Local(_)) => {
                (right, left.tagged_integer_literal())
            }
            Binary::Add => (left, right.tagged_integer_literal()),
            Binary::Subtract => (left, right.tagged_integer_literal().map(|n| -n)),
            _ => return ordinary,
        };
        // An untagged base has magnitude at least 2^62. Even after
        // displacement by 2^61 it cannot index a Vec of eight-byte words.
        // Larger offsets can cancel a heap integer into the valid range.
        if let ExprKind::Local(slot) = local.kind
            && local.ty == Type::Int
            && !self.expression_rebound[slot]
            && let Some(delta) = delta
            && delta != 0
            && delta.unsigned_abs() <= 1 << 61
        {
            (local, delta)
        } else {
            ordinary
        }
    }

    fn int_buffer_address(
        &mut self,
        slot: usize,
        index: &Value,
        offset: i64,
        nonnegative: bool,
        assignment: bool,
    ) -> String {
        self.int_view_address(
            self.int_buffers[&slot].clone(),
            index,
            offset,
            nonnegative,
            assignment,
        )
    }

    /// Even the longest Vec of words has fewer than 2^61 elements.
    /// Normalize negative indices before the bounds check so every
    /// rejected word takes the error edge.
    fn int_view_address(
        &mut self,
        (data, len): (String, String),
        index: &Value,
        offset: i64,
        nonnegative: bool,
        assignment: bool,
    ) -> String {
        let word = self.word(index);
        let at = if nonnegative && offset == 0 {
            self.index_word(index, true)
        } else {
            let mut raw = self.instruction(format!("ashr i64 {word}, 1"));
            if offset != 0 {
                // A shifted word is in [-2^62, 2^62). Add the offset
                // before normalizing negatives, in the full signed range.
                raw = self.instruction(format!("add nsw i64 {raw}, {offset}"));
            }
            let negative = self.instruction(format!("icmp slt i64 {raw}, 0"));
            let shift = self.instruction(format!("select i1 {negative}, i64 {len}, i64 0"));
            self.instruction(format!("add nsw i64 {raw}, {shift}"))
        };
        let mut valid = self.instruction(format!("icmp ult i64 {at}, {len}"));
        if !index.small_integer {
            let tag = self.instruction(format!("trunc i64 {word} to i1"));
            valid = self.instruction(format!("and i1 {tag}, {valid}"));
        }
        let (read, error) = (self.label(), self.label());
        self.body.conditional(&valid, &read, &error, Some(true));
        self.start(&error);
        // Recreate the exact Python index only on failure. Promotion and
        // cancellation at the platform index limit change the diagnostic.
        let exact = (offset != 0).then(|| self.binary(Binary::Add, index, &small(offset)));
        let diagnostic = exact.as_ref().map_or(&word, |v| &v.operand);
        self.line(format!(
            "call void @imre_list_index_error(i64 {diagnostic}, i32 {})",
            u32::from(assignment)
        ));
        if let Some(exact) = exact {
            self.release(&exact);
        }
        self.propagate_pending(None);
        self.start(&read);
        self.instruction(format!("getelementptr inbounds i64, ptr {data}, i64 {at}"))
    }

    pub(super) fn int_view_borrow(
        &mut self,
        view: (String, String),
        at: &Value,
        offset: i64,
        nonnegative: bool,
    ) -> Value {
        let address = self.int_view_address(view, at, offset, nonnegative, false);
        let word = self.instruction(format!("load i64, ptr {address}"));
        self.decode_word(word, Type::Int)
    }

    pub(super) fn fixed_int_get(&mut self, slot: usize, at: &Value, offset: i64) -> Value {
        let value = self.int_view_borrow(self.int_buffers[&slot].clone(), at, offset, false);
        self.retain(&value);
        value
    }

    pub(super) fn fixed_int_set(&mut self, slot: usize, at: &Value, offset: i64, value: &Value) {
        let address = self.int_buffer_address(slot, at, offset, false, true);
        let word = self.word(value);
        self.replace_int_word(&address, &word);
    }

    /// Check the target before evaluating the right-hand side. The list
    /// still owns the old word if that evaluation raises.
    pub(super) fn int_buffer_update(
        &mut self,
        receiver: &Expr,
        index: &Expr,
        op: Binary,
        rhs: &Expr,
    ) -> bool {
        let ExprKind::Local(slot) = receiver.kind else {
            return false;
        };
        if !self.int_buffers.contains_key(&slot) || !scalar_update(receiver, index, op, rhs) {
            return false;
        }
        let nonnegative = self.nonnegative_index(index);
        let (index, offset) = self.view_index(index, true);
        let index = self.integer_operand(index, None);
        let address = self.int_buffer_address(slot, &index.value, offset, nonnegative, false);
        let old = Value {
            ty: Type::Int,
            operand: self.instruction(format!("load i64, ptr {address}")),
            small_integer: false,
        };
        let right = self.integer_operand(rhs, None);
        let value = self.binary(op, &old, &right.value);
        // The operation produced an owner, including when both operands
        // came from the same slot. Transfer it before dropping the old one.
        self.forget(&value);
        self.line(format!("store i64 {}, ptr {address}", value.operand));
        self.line(format!(
            "call void @release_int_nonzero(i64 {})",
            old.operand
        ));
        self.release_operand(&right);
        self.release_operand(&index);
        true
    }

    /// Acquiring first also covers shared heap integers and self-assignment.
    fn replace_int_word(&mut self, address: &str, word: &str) {
        let old = self.instruction(format!("load i64, ptr {address}"));
        self.line(format!("call void @retain_int_nonzero(i64 {word})"));
        self.line(format!("store i64 {word}, ptr {address}"));
        self.line(format!("call void @release_int_nonzero(i64 {old})"));
    }

    pub(super) fn int_buffer_loop(
        &mut self,
        statement: &Statement,
    ) -> BTreeMap<usize, (String, String)> {
        let previous = self.int_buffers.clone();
        let mut writes = BTreeSet::new();
        if !updates(self, statement, &mut writes) || writes.is_empty() {
            return previous;
        }
        // Incoming parameters with no rebinding stay rooted for the whole call.
        // Taking two views of the same list is valid; neither caches any elements.
        for slot in writes {
            if self.int_buffers.contains_key(&slot) {
                continue;
            }
            let receiver = self.borrow_slot(slot);
            self.remember_int_buffer(slot, &receiver);
        }
        previous
    }

    /// Immediate-to-immediate copies bypass reference counting. Invalid indices
    /// use the original source-before-destination check and leave the loop.
    pub(super) fn int_buffer_copy(
        &mut self,
        slot: usize,
        list: &Value,
        source: &Value,
        target: &Value,
    ) -> bool {
        let Some((data, len)) = self.int_buffers.get(&slot).cloned() else {
            return false;
        };
        let from = self.index_word(source, true);
        let to = self.index_word(target, true);
        let source_ok = self.instruction(format!("icmp ult i64 {from}, {len}"));
        let target_ok = self.instruction(format!("icmp ult i64 {to}, {len}"));
        let both = self.instruction(format!("and i1 {source_ok}, {target_ok}"));
        let (read, write, owners, error, done) = (
            self.label(),
            self.label(),
            self.label(),
            self.label(),
            self.label(),
        );
        self.body.conditional(&both, &read, &error, Some(true));
        self.start(&error);
        self.line(format!(
            "call i32 @imre_list_copy_index(ptr {}, i64 {to}, i64 {from})",
            list.operand
        ));
        self.propagate_pending(None);
        self.start(&read);
        let value = self.load_list_word(&data, &from);
        let address = self.instruction(format!("getelementptr inbounds i64, ptr {data}, i64 {to}"));
        let old = self.instruction(format!("load i64, ptr {address}"));
        let tags = self.instruction(format!("and i64 {old}, {value}"));
        let immediate = self.instruction(format!("trunc i64 {tags} to i1"));
        self.body
            .conditional(&immediate, &write, &owners, Some(true));
        self.start(&write);
        self.line(format!("store i64 {value}, ptr {address}"));
        self.jump(&done);
        self.start(&owners);
        // Acquire before replacing so even a BigInt self-copy stays rooted.
        // The only mutable element access in this region uses the exported view.
        self.line(format!("call void @imre_int_retain(i64 {value})"));
        self.line(format!("store i64 {value}, ptr {address}"));
        self.line(format!("call void @imre_int_release(i64 {old})"));
        self.jump(&done);
        self.start(&done);
        true
    }
}

fn integer_field(receiver: &Expr) -> Option<(usize, usize)> {
    if receiver.ty == Type::ListInt
        && let ExprKind::Field(root, field) = &receiver.kind
        && matches!(root.ty, Type::Class(_))
        && let ExprKind::Local(slot) = root.kind
    {
        return Some((slot, *field));
    }
    None
}

/// Recognize a parallel assignment of two indexed integer elements. Both
/// reads must precede both stores and only hidden unpacking slots may change.
fn swap_slots(body: &[Statement], clear: &[usize]) -> Option<(usize, usize, usize)> {
    let [a, b] = clear else { return None };
    let [
        Statement::Assign(x, first),
        Statement::Assign(y, second),
        left,
        right,
    ] = body
    else {
        return None;
    };
    if x != a || y != b || x == y {
        return None;
    }
    let read = |value: &Expr| {
        let ExprKind::Builtin(Builtin::ListGet(_), args) = &value.kind else {
            return None;
        };
        let [list, index] = args.as_slice() else {
            return None;
        };
        let (ExprKind::Local(slot), ExprKind::Local(at)) = (&list.kind, &index.kind) else {
            return None;
        };
        (list.ty == Type::ListInt && index.ty == Type::Int && !clear.contains(at))
            .then_some((*slot, *at))
    };
    let (list, j) = read(first)?;
    let (other, i) = read(second)?;
    let writes = |statement: &Statement, at: usize, temp: usize| {
        let Statement::SetItem(ir::ItemOrder::Assignment, receiver, index, item) = statement else {
            return false;
        };
        matches!(receiver.kind, ExprKind::Local(slot) if slot == list)
            && matches!(index.kind, ExprKind::Local(slot) if slot == at)
            && matches!(&item.kind, ExprKind::Scope { body, value, clear }
                if body.is_empty() && clear == &[temp] && matches!(value.kind, ExprKind::Local(slot) if slot == temp))
    };
    (list == other && writes(left, i, *x) && writes(right, j, *y)).then_some((list, i, j))
}

impl Emitter<'_, '_> {
    /// Move owners as a pair. No call or error edge can intervene between
    /// the loads and stores. Nonstandard indices retain the original checks,
    /// including the first failing source expression and its location.
    pub(super) fn swap_int_items(&mut self, body: &[Statement], clear: &[usize]) -> Option<String> {
        let (list, i, j) = swap_slots(body, clear)?;
        let a = self.borrow_slot(i).operand;
        let b = self.borrow_slot(j).operand;
        let (data, len) = if let Some(view) = self.int_buffers.get(&list) {
            view.clone()
        } else {
            let owner = self.borrow_slot(list);
            self.remember_int_buffer(list, &owner);
            self.int_buffers.remove(&list).unwrap()
        };
        let tags = self.instruction(format!("and i64 {a}, {b}"));
        let small = self.instruction(format!("trunc i64 {tags} to i1"));
        let first = self.instruction(format!("lshr i64 {a}, 1"));
        let second = self.instruction(format!("lshr i64 {b}, 1"));
        let left = self.instruction(format!("icmp ult i64 {first}, {len}"));
        let right = self.instruction(format!("icmp ult i64 {second}, {len}"));
        let valid = self.instruction(format!("and i1 {left}, {right}"));
        let fast = self.instruction(format!("and i1 {small}, {valid}"));
        let [swap, fallback, done] = std::array::from_fn(|_| self.label());
        self.body.conditional(&fast, &swap, &fallback, Some(true));
        self.start(&swap);
        let x = self.instruction(format!(
            "getelementptr inbounds i64, ptr {data}, i64 {first}"
        ));
        let y = self.instruction(format!(
            "getelementptr inbounds i64, ptr {data}, i64 {second}"
        ));
        let lhs = self.instruction(format!("load i64, ptr {x}"));
        let rhs = self.instruction(format!("load i64, ptr {y}"));
        self.line(format!("store i64 {rhs}, ptr {x}"));
        self.line(format!("store i64 {lhs}, ptr {y}"));
        self.jump(&done);
        self.start(&fallback);
        Some(done)
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn offset_checks_add_to_decoded_indices_and_keep_oversized_cancellation() {
        let source = include_str!("../../../../tests/fixtures/primitives/index_offsets.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        let body = |id| {
            let start = format!("define internal i8 @fn_{id}(");
            llvm.split_once(&start)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        };
        let transfer = body(0);
        assert!(transfer.contains("call ptr @imre_list_update_view("));
        for delta in [-2, -1, 1, 2] {
            let suffix = format!(", {delta}");
            assert!(
                transfer
                    .lines()
                    .any(|line| line.contains(" = add nsw i64 ") && line.ends_with(&suffix)),
                "{transfer}"
            );
        }
        // A large constant and a heap integer can cancel. Adding the literal
        // must then precede the bounds check, even on the successful edge.
        let cancel = body(3);
        assert!(cancel.contains("call ptr @imre_list_update_view("));
        let before = cancel
            .split_once("call void @imre_list_index_error(")
            .unwrap()
            .0;
        assert!(before.contains("call i64 @int_add("));
        assert!(!before.lines().any(
            |line| line.contains(" = add nsw i64 ") && line.ends_with(", 4611686018427387903")
        ));
    }

    #[test]
    fn mixed_integer_updates_share_storage_until_an_operand_can_grow_it() {
        let source = include_str!("../../../../tests/fixtures/primitives/augmented_words.py");
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            let body = |id| {
                let start = format!("define internal i8 @fn_{id}(");
                llvm.split_once(&start)
                    .unwrap()
                    .1
                    .split_once("\n}")
                    .unwrap()
                    .0
            };
            let view = "call ptr @imre_list_update_view(";
            let combine = body(0);
            assert_eq!(
                combine.matches(view).count(),
                if plain_native { 0 } else { 2 }
            );
            if !plain_native {
                assert!(!combine.contains("call i64 @imre_list_get"));
                assert!(!combine.contains("call i32 @imre_list_set"));
                assert!(combine.contains("call i64 @int_xor("));
            }
            // grow(other) can invalidate a buffer borrowed through items.
            assert!(!body(4).contains(view));
        }
    }

    #[test]
    fn adjacent_item_groups_end_before_an_alias_can_resize_the_list() {
        let source = r#"
def update(keys: list[int], positions: list[int], i: int, j: int) -> int:
    value = keys[i]
    slot = positions[j]
    keys[slot] = value
    positions[i] = slot
    positions.append(j)
    return keys[-1]

a = [1, 0]
print(update(a, a, 0, 1))
"#;
        for plain_native in [false, true] {
            let llvm = compile(
                source,
                &CompileOptions {
                    plain_native,
                    ..Default::default()
                },
            )
            .unwrap();
            let body = llvm
                .split_once("define internal i64 @fn_0(")
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0;
            let view = "call ptr @imre_list_update_view(";
            assert_eq!(body.matches(view).count(), if plain_native { 0 } else { 2 });
            if !plain_native {
                assert!(!body.contains("call i32 @imre_list_set("));
                assert!(!body.contains("call i32 @imre_list_set_index("));
                assert!(!body.contains("call i64 @imre_list_borrow("));
                let (_, after) = body.split_once("call i32 @imre_list_append(").unwrap();
                assert!(after.contains("call i64 @imre_list_get("));
            }
        }
    }

    #[test]
    fn a_field_capture_can_root_a_fixed_loop_but_not_a_resizing_one() {
        let source = include_str!("../../../../tests/fixtures/primitives/captured_links.py");
        for plain_native in [false, true] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            let view = "call ptr @imre_list_update_view(";
            assert_eq!(llvm.matches(view).count(), usize::from(!plain_native));
            if !plain_native {
                let body = llvm
                    .split_once(view)
                    .unwrap()
                    .1
                    .split_once("\n}")
                    .unwrap()
                    .0;
                assert!(!body.contains("call i64 @imre_list_get"));
                assert!(!body.contains("call i32 @imre_list_set"));
                assert_eq!(body.matches("call void @imre_list_index_error(").count(), 4);
            }
        }
    }

    #[test]
    fn updating_an_integer_field_does_not_invalidate_a_borrowed_list() {
        let source = include_str!("../../../../tests/fixtures/classes/integer_field_update.py");
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(llvm.contains("call ptr @imre_list_data_readonly("));
        let changed = source.replace(
            "self.value ^= table.values[at]",
            "table.values.append(at)\n        self.value ^= table.values[at]",
        );
        let llvm = compile(&changed, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call ptr @imre_list_data_readonly("));
    }

    #[test]
    fn repeated_field_loads_require_read_only_scalar_code() {
        for (between, fast) in [
            ("", true),
            ("self.data.append(2)\n        ", false),
            ("alias = self.data\n        alias.clear()\n        ", false),
            ("self.replace()\n        ", false),
        ] {
            let source = format!(
                "class Row:
    def __init__(self, data: list[int]) -> None:
        self.data = data
    def replace(self) -> None:
        self.data = [17]
    def gap(self, i: int, j: int) -> int:
        a = self.data[i] + 1
        {between}return a - self.data[j]

print(Row([3, 4]).gap(0, -1))
"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.matches("call ptr @imre_list_data_readonly(").count(),
                usize::from(fast),
                "{between}"
            );
            if fast {
                assert!(!llvm.contains("call i64 @imre_list_borrow("));
                assert_eq!(llvm.matches("call void @imre_list_index_error(").count(), 2);
            }
        }
    }

    #[test]
    fn swap_requires_both_reads_from_the_same_list_in_reverse_order() {
        for (rhs, fast) in [
            ("x[j], x[i]", true),
            ("x[i], x[j]", false),
            ("y[j], x[i]", false),
            ("x[j + 1], x[i]", false),
        ] {
            let source = format!(
                "def swap(x: list[int], y: list[int], i: int, j: int) -> None:\n    x[i], x[j] = {rhs}\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_list_update_view("),
                fast,
                "{rhs}"
            );
        }
    }

    #[test]
    fn a_final_return_allows_an_update_view_but_an_earlier_escape_does_not() {
        for (before, fast) in [("", true), ("other = x\n    other.append(0)\n    ", false)] {
            let source = format!(
                "def build(n: int) -> list[int]:\n    x = [0] * n\n    {before}x[0] += 1\n    return x\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call ptr @imre_list_update_view("),
                fast,
                "{before}"
            );
        }
    }
}
