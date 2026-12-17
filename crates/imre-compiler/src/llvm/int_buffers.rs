//! Borrow the backing storage of stable integer-list parameters during loops
//! that only read or overwrite integer elements. Aliases keep seeing each store.
use super::*;
use std::collections::BTreeSet;

/// A fresh local integer list can keep its backing buffer across calls when its
/// only observed uses are scalar reads, overwrites, or length checks.
pub(super) fn fixed_locals(f: &Function) -> Vec<bool> {
    let mut starts = HashSet::new();
    let mut fixed = vec![false; f.locals.len()];
    for statement in &f.body {
        if let Statement::Assign(slot, value) = statement
            && value.ty == Type::ListInt
            && matches!(
                value.kind,
                ExprKind::List(_) | ExprKind::Binary(Binary::Multiply, _, _, ..)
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
    ir::walk_statements(&f.body, &mut |s| {
        if let Statement::SetItem(
            _,
            Expr {
                kind: ExprKind::Local(slot),
                ..
            },
            _,
            _,
        ) = s
        {
            uses[*slot] -= 1;
        }
    });
    ir::walk_expressions(&f.body, &mut |value| match &value.kind {
        ExprKind::Local(slot) => uses[*slot] += 1,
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
        Statement::AugmentItem(receiver, index, Binary::Add, delta) => {
            let ExprKind::Local(slot) = receiver.kind else {
                return false;
            };
            if receiver.ty != Type::ListInt
                || !emit.borrowed_params[slot]
                || delta.ty != Type::Int
                || !scalar(index)
                || !scalar(delta)
            {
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
    /// After the last resize or call, root each incoming list once for a
    /// scalar loop and its surrounding reads and writes. Parameters may alias:
    /// the view caches addresses and bounds, never element values.
    pub(super) fn int_buffer_region(&self, f: &Function) -> Option<(usize, BTreeSet<usize>)> {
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
                Statement::If(test, yes, no) | Statement::While(test, yes, no) => {
                    scalar(test) && yes.iter().chain(no).all(|s| fixed_region(s, types))
                }
                Statement::Return(value) => scalar(value) || matches!(value.kind, ExprKind::None),
                Statement::Break | Statement::Continue | Statement::Exhaust => true,
                _ => false,
            }
        }
        let start = f
            .body
            .iter()
            .rposition(|s| !fixed_region(s, &f.locals))
            .map_or(0, |i| i + 1);
        let tail = &f.body[start..];
        let mut has_loop = false;
        ir::walk_statements(tail, &mut |s| has_loop |= matches!(s, Statement::While(..)));
        if !has_loop {
            return None;
        }
        let mut slots = BTreeSet::new();
        ir::walk_expressions(tail, &mut |e| {
            if let ExprKind::Local(slot) = e.kind
                && e.ty == Type::ListInt
                && self.borrowed_params[slot]
            {
                slots.insert(slot);
            }
        });
        (!slots.is_empty()).then_some((start, slots))
    }

    pub(super) fn enter_int_buffer_region(&mut self, slots: BTreeSet<usize>) {
        for slot in slots {
            let list = self.borrow_slot(slot);
            self.remember_int_buffer(slot, &list);
            self.fixed_int_lists[slot] = true;
        }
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

    /// A valid list index necessarily fits a tagged integer: even the longest
    /// Vec of words has fewer than 2^61 elements. Normalize negative indices
    /// before the bounds check so every rejected word takes the error edge.
    fn int_buffer_address(
        &mut self,
        slot: usize,
        index: &Value,
        nonnegative: bool,
        assignment: bool,
    ) -> String {
        let (data, len) = self.int_buffers[&slot].clone();
        let word = self.word(index);
        let at = if nonnegative {
            self.index_word(index, true)
        } else {
            let raw = self.instruction(format!("ashr i64 {word}, 1"));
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
        // Keep the original diagnostic (including oversized indices) and
        // source location. No runtime call or join on the successful edge.
        self.line(format!(
            "call void @imre_list_index_error(i64 {word}, i32 {})",
            u32::from(assignment)
        ));
        self.propagate_pending(None);
        self.start(&read);
        self.instruction(format!("getelementptr inbounds i64, ptr {data}, i64 {at}"))
    }

    pub(super) fn int_buffer_borrow(
        &mut self,
        slot: usize,
        at: &Value,
        nonnegative: bool,
    ) -> Value {
        let address = self.int_buffer_address(slot, at, nonnegative, false);
        let word = self.instruction(format!("load i64, ptr {address}"));
        self.decode_word(word, Type::Int)
    }

    pub(super) fn fixed_int_get(&mut self, slot: usize, at: &Value) -> Value {
        let value = self.int_buffer_borrow(slot, at, false);
        self.retain(&value);
        value
    }

    pub(super) fn fixed_int_set(&mut self, slot: usize, at: &Value, value: &Value) {
        let address = self.int_buffer_address(slot, at, false, true);
        let word = self.word(value);
        self.replace_int_word(&address, &word);
    }

    /// Only updates() admits augmented writes while a view is live. The whole
    /// loop excludes resizing, callbacks and mutation outside these views.
    pub(super) fn int_buffer_add(&mut self, slot: usize, index: &Expr, delta: &Expr) {
        debug_assert!(scalar(index) && scalar(delta));
        let nonnegative = self.nonnegative_index(index);
        let index = self.integer_operand(index, None);
        let address = self.int_buffer_address(slot, &index.value, nonnegative, false);
        let old = self.instruction(format!("load i64, ptr {address}"));
        // The slot still owns the old word if evaluating the addend raises.
        let delta = self.integer_operand(delta, None);
        let sum = self
            .body
            .integer_arithmetic(Binary::Add, &old, &delta.value.operand, false);
        // Transfer the owned sum directly and release the displaced word.
        self.line(format!("store i64 {}, ptr {address}", sum.operand));
        self.line(format!("call void @release_int_nonzero(i64 {old})"));
        self.release_operand(&delta);
        self.release_operand(&index);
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
