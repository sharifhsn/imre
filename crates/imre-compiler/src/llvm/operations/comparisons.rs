//! Source-ordered comparison links, with an early exit for each false middle result.
use super::super::{Compare, Expr, Type, Value, read_only_field_operand};
use super::ValueJoin;
use crate::ir::{Builtin, ExprKind};
use crate::llvm::{CheckedFaultOrigin, Emitter};
use ruff_python_ast::CmpOp;

impl Value {
    pub(in crate::llvm) fn condition(bit: String) -> Self {
        Self {
            ty: Type::Bool,
            operand: bit,
            small_integer: false,
        }
    }
}

impl Emitter<'_, '_> {
    /// Native integer parsing and string-set probes accept borrowed text.
    /// Only a local set read is safe to move before the bounds check.
    pub(in crate::llvm) fn borrowed_field(
        &mut self,
        op: &Builtin,
        expressions: &[Expr],
    ) -> Option<Value> {
        let ExprKind::Builtin(Builtin::SplitTextField(index, origin), args) =
            &expressions.first()?.kind
        else {
            return None;
        };
        let ExprKind::Local(slot) = args[0].kind else {
            unreachable!()
        };
        let source = self.borrow_slot(slot);
        let field = format!(
            "ptr {}, ptr %text_fields{slot}, i32 {index}",
            source.operand
        );
        match (op, expressions) {
            (
                Builtin::Int(conversion)
                | Builtin::SplitIntList {
                    origin: conversion, ..
                },
                [_],
            ) => {
                let origins = crate::ir::SplitFieldOrigins {
                    index: origin.clone(),
                    conversion: conversion.clone(),
                };
                let (ty, operand) =
                    self.at_fault_origin(Some(CheckedFaultOrigin::SplitField(origins)), |e| {
                        if let Builtin::SplitIntList { sep, strip, .. } = op {
                            let strip = strip.map_or(-1, i32::from);
                            let call = format!(
                                "call ptr @imre_str_field_int_list({field}, i32 {sep}, i32 {strip})"
                            );
                            (Type::ListInt, e.checked_pointer(call))
                        } else {
                            let call = format!("call i64 @imre_str_field_int({field})");
                            (Type::Int, e.checked_instruction(call))
                        }
                    });
                Some(Value {
                    ty,
                    operand,
                    small_integer: false,
                })
            }
            (Builtin::SetContains, [_, set])
                if matches!(set.kind, ExprKind::Local(_))
                    && self.module.types.set_element(set.ty) == Some(Type::Str) =>
            {
                let set = self.operand(set);
                let status = self.instruction(format!(
                    "call i32 @imre_set_contains_field({field}, ptr {})",
                    set.value.operand
                ));
                let failed = self.instruction(format!("icmp slt i32 {status}, 0"));
                self.check_failed_at(&failed, origin.as_deref());
                self.release_operand(&set);
                Some(Value::condition(
                    self.instruction(format!("icmp eq i32 {status}, 1")),
                ))
            }
            _ => None,
        }
    }

    /// Only an immutable literal can be moved across the checked subscription.
    pub(in crate::llvm) fn split_field_equal(
        &mut self,
        left: &Expr,
        right: &Expr,
        op: CmpOp,
    ) -> Option<Value> {
        let (literal, field) = match (&left.kind, &right.kind) {
            (ExprKind::Str(s), field) | (field, ExprKind::Str(s)) => (s, field),
            _ => return None,
        };
        let ExprKind::Builtin(Builtin::SplitTextField(index, origin), args) = field else {
            return None;
        };
        let ExprKind::Local(slot) = args[0].kind else {
            unreachable!()
        };
        let source = self.operand(&args[0]);
        let literal = self.literal_root(literal.as_bytes(), Type::Str);
        let status = self.instruction(format!(
            "call i32 @imre_str_field_eq(ptr {}, ptr %text_fields{slot}, i32 {index}, ptr {})",
            source.value.operand, literal.operand
        ));
        let failed = self.instruction(format!("icmp slt i32 {status}, 0"));
        self.check_failed_at(&failed, origin.as_deref());
        self.release_operand(&source);
        Some(Value::condition(self.instruction(format!(
            "icmp eq i32 {status}, {}",
            i32::from(op == CmpOp::Eq)
        ))))
    }

    /// A display evaluates every field before the first comparison. A stored tuple
    /// keeps its immutable fields alive until the search releases the tuple.
    pub(in crate::llvm) fn tuple_membership(
        &mut self,
        needle: &Value,
        tuple: &Expr,
        found: bool,
    ) -> Value {
        let fields = self
            .module
            .types
            .fields(tuple.ty)
            .expect("checked fixed tuple");
        let mut items = Vec::new();
        let stored = if let ExprKind::Tuple(values) = &tuple.kind {
            items.extend(values.iter().map(|item| self.operand(item)));
            None
        } else {
            Some(self.operand(tuple))
        };
        let done = self.body.name("tuple_contains");
        let mut result = ValueJoin::default();
        for (index, ty) in fields.into_iter().enumerate() {
            let field;
            let item = if let Some(tuple) = &stored {
                let ptr = self.field_pointer(&tuple.value, index);
                field = self.field_value(&ptr, ty);
                &field
            } else {
                &items[index].value
            };
            let equal = self.compare(Compare::Equal, item, needle);
            let next = self.body.name("tuple_next");
            result.incoming(&mut self.body, Value::condition(found.to_string()));
            self.body.branch(&equal.operand, &done, &next);
            self.body.start(&next);
        }
        result.jump(
            &mut self.body,
            &done,
            Value::condition((!found).to_string()),
        );
        self.body.start(&done);
        let result = result
            .finish(&mut self.body)
            .expect("tuple search reaches its result");
        for item in items.iter().rev().chain(stored.iter()) {
            self.release_operand(item);
        }
        result
    }

    pub(super) fn comparisons(&mut self, values: &[Expr], ops: &[CmpOp]) -> Value {
        if !self.plain_native
            && let Some(result) = self.specialized_comparison(values, ops)
        {
            return result;
        }
        let immediate = ops.len() == 1
            && matches!(
                values[0].ty,
                Type::Str | Type::StrLiteral(_) | Type::Tuple(_)
            )
            && values.iter().all(read_only_field_operand);
        let done = self.body().name("compare_end");
        let mut join = ValueJoin::default();
        let operand = |code: &mut Self, expr: &Expr| {
            if immediate {
                code.immediate_receiver(expr)
            } else {
                code.operand(expr)
            }
        };
        debug_assert_eq!(values.len(), ops.len() + 1);
        let mut left = operand(self, &values[0]);
        if let Some((_, tuple, found)) = Compare::tuple_membership(values, ops) {
            let result = self.tuple_membership(&left.value, tuple, found);
            self.release_operand(&left);
            return result;
        }
        for (index, (&op, expr)) in ops.iter().zip(&values[1..]).enumerate() {
            let right = operand(self, expr);
            let op = Compare::from_operator(op).expect("checked native comparison");
            let value = self.compare(op, &left.value, &right.value);
            self.release_operand(&left);
            if index + 1 == ops.len() {
                self.release_operand(&right);
                return if index != 0 {
                    join.jump(self.body(), &done, value);
                    self.body().start(&done);
                    join.finish(self.body()).expect("comparison has a result")
                } else {
                    value
                };
            }
            let bit = value.operand;
            let next = self.body().name("compare_next");
            let stop = self.body().name("compare_stop");
            self.body().branch(&bit, &next, &stop);
            self.body().start(&stop);
            let saved = self.temporaries.clone();
            self.release_operand(&right);
            join.jump(self.body(), &done, Value::condition("false".into()));
            self.body().start(&next);
            self.temporaries = saved;
            left = right;
        }
        unreachable!("checked comparisons end with a result")
    }

    /// A canonical heap integer is outside the tagged range, so equality
    /// needs a numeric comparison only when both operands can be heap words.
    /// Ordering by the signed word is valid only with two tagged operands.
    pub(in crate::llvm) fn integer_relation(
        &mut self,
        order: Compare,
        left: &Value,
        right: &Value,
        fallback: impl FnOnce(&mut Self) -> Value,
    ) -> Value {
        let (x, y) = (&left.operand, &right.operand);
        let direct = |code: &mut Self| {
            let predicate = order.signed_predicate();
            let bit = code
                .body()
                .instruction(format!("icmp {predicate} i64 {x}, {y}"));
            Value::condition(bit)
        };
        // Distinct unbounded integers can have the same low word. In
        // wrapping mode only a pair of immediates can skip normalization.
        let wrapping = self.module.policy.wraps_integers();
        let equality =
            !wrapping && !self.plain_native && matches!(order, Compare::Equal | Compare::NotEqual);
        let (known, combine) = if equality {
            (left.small_integer || right.small_integer, "or")
        } else {
            (left.small_integer && right.small_integer, "and")
        };
        if known {
            return direct(self);
        }
        let tags = self.body().instruction(format!("{combine} i64 {x}, {y}"));
        let tagged = self.body().instruction(format!("trunc i64 {tags} to i1"));
        ValueJoin::select(
            self,
            Self::body,
            |code, yes, no| code.body().conditional(&tagged, yes, no, Some(true)),
            direct,
            |code| {
                if !wrapping {
                    return fallback(code);
                }
                let a = code.decode_i64(left);
                let b = code.decode_i64(right);
                let cmp = order.signed_predicate();
                Value::condition(code.instruction(format!("icmp {cmp} i64 {a}, {b}")))
            },
        )
        .expect("a comparison has a normal edge")
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn equality_needs_two_heap_candidates_for_the_slow_path() {
        let source = r#"def is_zero(x: int) -> bool:
    return x == 0

def different(x: int) -> bool:
    return 17 != x

def equal(x: int, y: int) -> bool:
    return x == y

def below(x: int, y: int) -> bool:
    return x < y

def above(x: int) -> bool:
    return x > 1
"#;
        let output = compile(source, &CompileOptions::default()).unwrap();
        let body = |id: usize| {
            output
                .split_once(&format!("define internal i1 @fn_{id}("))
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        };
        for (id, predicate) in [(0, "eq"), (1, "ne")] {
            let ir = body(id);
            assert!(ir.contains(&format!("icmp {predicate} i64 ")), "{ir}");
            assert!(!ir.contains("call i32 @imre_int_compare("), "{ir}");
        }
        for (id, guard) in [(2, "or"), (3, "and"), (4, "and")] {
            let ir = body(id);
            assert!(ir.contains(&format!(" = {guard} i64 ")), "{ir}");
            assert!(ir.contains("call i32 @imre_int_compare("), "{ir}");
        }
    }
}
