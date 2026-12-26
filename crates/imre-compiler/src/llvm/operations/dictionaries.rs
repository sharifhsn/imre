use super::Emitter;
use crate::ir::{Binary, Builtin, DictEntry, Expr, ExprKind, ItemOrder, Statement, Type};
use crate::llvm::{IndexSign, Value, representation_kind};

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
        let word = self.word(&key);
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
            let word = self.word(&key);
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
            let word = self.word(&item);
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
            self.set_item(&dict, &key.value, &value.value, IndexSign::Unknown);
            self.release_operand(&value);
            self.release_operand(&key);
        }
        dict
    }
}

/// A complete indexed pull followed by one update and no other effects.
struct Histogram<'a> {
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
        let ExprKind::Builtin(Builtin::SequenceGetInBounds, ops) = &item.kind else {
            return None;
        };
        let [list, index] = ops.as_slice() else {
            return None;
        };
        let source = local(list)?;
        if item.ty != Type::Str
            || !matches!(list.ty, Type::List(_))
            || local(index) != Some(*cursor)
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
        if !matches!(table.ty, Type::Dict(_))
            || local(at)? != *key
            || !invariant(delta)
            || default.is_some_and(|value| !invariant(value))
        {
            return None;
        }
        Some(Self {
            source,
            cursor: *cursor,
            table: local(table)?,
            default,
            delta,
        })
    }
}

impl Emitter<'_, '_> {
    pub(super) fn histogram_prefix(&mut self, test: &Expr, body: &[Statement], repeat: &str) {
        let Some(plan) = Histogram::recognize(test, body) else {
            return;
        };
        if self.module.types.mapping(self.locals[plan.table]) != Some((Type::Str, Type::Int)) {
            return;
        }
        let mut argument = |expr: &Expr| match local(expr) {
            Some(slot) => self.borrow_slot(slot).operand,
            None => super::small(expr.tagged_integer_literal().unwrap()).operand,
        };
        let delta = argument(plan.delta);
        let default = plan.default.map(argument).unwrap_or_else(|| "0".into());
        let table = self.borrow_slot(plan.table).operand;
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
