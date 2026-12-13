use super::Emitter;
use crate::ir::{Binary, Builtin, DictEntry, Expr, ExprKind, ItemOrder, Statement, Type};
use crate::llvm::{Value, representation_kind};

impl Emitter<'_, '_> {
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

    /// A successful membership test can lend the object to an immediate
    /// read. The caller must finish consuming it before any Python effects.
    pub(super) fn guarded_bucket(&mut self, test: &Expr, read: &Expr) -> Option<Value> {
        let (d, k) = self.guarded_set_slots(test, read)?;
        let key = self.borrow_slot(k);
        let dict = self.borrow_slot(d);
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
