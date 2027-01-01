//! Lower chains of machine-integer operations without allocating intermediates.
//!
//! A raw word is a signed i64. It is never a pointer, a tagged integer,
//! a null sentinel or an owner. Consume a borrowed source before evaluating
//! the next argument, which may replace or release its storage.
use super::{Binary, Builtin, Emitter, Expr, ExprKind, Type, UnaryOp, Value};
use crate::ir::WrappingOp;
use crate::policy::words::word_operation;

fn update(op: Binary) -> bool {
    matches!(
        op,
        Binary::Wrap64(WrappingOp::Add | WrappingOp::Subtract | WrappingOp::Multiply)
    )
}

/// Presence guards evaluate in their original scopes. An untagged
/// projection remains a word until a consumer actually needs a handle.
fn field_word(expr: &Expr) -> bool {
    let mut value = expr;
    while let ExprKind::Scope { value: inner, .. } = &value.kind {
        value = inner;
    }
    matches!(value.kind, ExprKind::Builtin(Builtin::WordField(_), _))
}

impl Emitter<'_, '_> {
    /// Only use this after proving the receiver stays alive and the
    /// projection cannot rebind or resize the list. Keep its error site.
    pub(in crate::llvm) fn direct_word_index(&mut self, expr: &Expr) -> Option<String> {
        field_word(expr).then(|| self.word_operand(expr))
    }

    /// Only the outer consumer materializes a portable integer handle.
    pub(super) fn word_operand(&mut self, expr: &Expr) -> String {
        debug_assert!(expr.ty == Type::Int);
        match &expr.kind {
            ExprKind::Local(slot) if self.word_snapshots.get(*slot) == Some(&true) => {
                return self.instruction(format!("load i64, ptr %snapshot{slot}"));
            }
            ExprKind::Local(slot) if self.word_frame => {
                return self.instruction(format!("load i64, ptr %local{slot}"));
            }
            ExprKind::Call(id, args)
                if self.word_functions.contains(*id)
                    && args.values.iter().all(|v| v.ty == Type::Int) =>
            {
                return self.word_call(*id, args);
            }
            ExprKind::Scope { body, value, clear } if field_word(value) => {
                self.push_slot_cleanup(clear);
                self.emit_block(body);
                let raw = self.word_operand(value);
                self.cleanups.pop();
                self.clear_slots(clear);
                return raw;
            }
            ExprKind::Conditional(test, yes, no) if self.word_frame => {
                return self.word_select(test, yes, no);
            }
            ExprKind::Local(slot)
                if let Some((_, value)) =
                    self.word_indices.iter().rev().find(|(id, _)| id == slot) =>
            {
                return value.clone();
            }
            ExprKind::Int(s) if s.parse::<i64>().is_ok() => return s.clone(),
            ExprKind::Binary(op, left, right, ..) if word_operation(*op, left, right) => {
                return self.word_binary_expression(*op, left, right);
            }
            ExprKind::Unary(op, operand) if operand.ty == Type::Int => {
                let value = self.word_operand(operand);
                return match op {
                    UnaryOp::USub => self.instruction(format!("sub i64 0, {value}")),
                    UnaryOp::Invert => self.instruction(format!("xor i64 {value}, -1")),
                    UnaryOp::UAdd => value,
                    UnaryOp::Not => unreachable!("not returns bool"),
                };
            }
            ExprKind::Builtin(op, args) => {
                if let Some(result) = self.word_builtin(op, args) {
                    return result;
                }
            }
            _ => {}
        }
        assert!(
            !self.word_frame,
            "a word frame must not decode a raw local as a tag"
        );
        let input = if self.plain_native {
            self.operand(expr)
        } else {
            self.integer_operand(expr, None)
        };
        let raw = self.decode_i64(&input.value);
        self.release_operand(&input);
        raw
    }

    pub(super) fn word_binary_expression(
        &mut self,
        op: Binary,
        left: &Expr,
        right: &Expr,
    ) -> String {
        let a = self.word_operand(left);
        let b = self.word_operand(right);
        self.word_operator(op, &a, &b)
    }

    /// Keep an isolated update between two tagged values in the same
    /// representation. Never interrupt a chain, raw induction variable,
    /// conversion or other arithmetic producer just to use this path.
    pub(super) fn tagged_word_update(
        &mut self,
        op: Binary,
        left: &Expr,
        right: &Expr,
    ) -> Option<Value> {
        let tagged = |expr: &Expr| match &expr.kind {
            ExprKind::Int(_) => expr.tagged_integer_literal().is_some(),
            ExprKind::Local(slot) => !self.word_indices.iter().any(|(id, _)| slot == id),
            ExprKind::Call(id, _) if self.word_functions.contains(*id) => false,
            ExprKind::Scope { .. } if field_word(expr) => false,
            ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Builtin(
                Builtin::IntegerPower
                | Builtin::IntHash
                | Builtin::Abs
                | Builtin::Int(_)
                | Builtin::WordField(_),
                ..,
            ) => false,
            // Other producers currently leave an integer owner, including
            // checked field reads, globals, list items and ordinary calls.
            // integer_operand protects the first value across the second.
            _ => true,
        };
        if self.plain_native || !update(op) || !tagged(left) || !tagged(right) {
            return None;
        }
        let a = self.integer_operand(left, Some(right));
        let b = self.integer_operand(right, None);
        let result = self.word_binary(op, &a.value, &b.value);
        self.release_operand(&a);
        self.release_operand(&b);
        Some(result)
    }

    /// Evaluate an augmented store after staging its receiver and RHS.
    pub(in crate::llvm) fn word_binary(
        &mut self,
        op: Binary,
        left: &Value,
        right: &Value,
    ) -> Value {
        if !self.plain_native && update(op) {
            self.output
                .local_helper("low_word", super::modular::LOW_WORD);
            self.output
                .local_helper("wrap_word", super::modular::WRAP_WORD);
            return self
                .body
                .integer_arithmetic(op, &left.operand, &right.operand, false);
        }
        let a = self.decode_i64(left);
        let b = self.decode_i64(right);
        let result = self.word_operator(op, &a, &b);
        self.encode_i64(&result)
    }

    fn word_guard(&mut self, failed: &str, symbol: &str) {
        self.when(failed, |e| {
            e.checked_line(format!("call void @{symbol}()"));
            e.body.end("unreachable");
        });
    }

    fn word_divisor(&mut self, a: &str, b: &str) -> String {
        let zero = self.instruction(format!("icmp eq i64 {b}, 0"));
        self.word_guard(&zero, "imre_i64_zero_divisor");
        // Even srem is undefined for MIN / -1. Substituting +1
        // gives the wrapped quotient MIN and the correct zero
        // remainder, before either LLVM operation is reached.
        let min = self.instruction(format!("icmp eq i64 {a}, -9223372036854775808"));
        let neg = self.instruction(format!("icmp eq i64 {b}, -1"));
        let overflow = self.instruction(format!("and i1 {min}, {neg}"));
        self.instruction(format!("select i1 {overflow}, i64 1, i64 {b}"))
    }

    /// Test the residue before materializing a tagged result. For divisibility,
    /// truncation and floor rounding agree on exactly the same zero remainders.
    pub(in crate::llvm) fn word_comparison(
        &mut self,
        left: &Expr,
        right: &Expr,
        op: super::super::Compare,
    ) -> Option<Value> {
        use super::super::Compare;
        let predicate = op.signed_predicate();
        if matches!(op, Compare::Equal | Compare::NotEqual) {
            for (value, zero) in [(left, right), (right, left)] {
                if zero.tagged_integer_literal() == Some(0)
                    && let ExprKind::Binary(Binary::Modulo, x, y, ..) = &value.kind
                    && x.ty == Type::Int
                    && y.ty == Type::Int
                {
                    let a = self.word_operand(x);
                    let b = self.word_operand(y);
                    let safe = self.word_divisor(&a, &b);
                    let rem = self.instruction(format!("srem i64 {a}, {safe}"));
                    return Some(Value::condition(
                        self.instruction(format!("icmp {predicate} i64 {rem}, 0")),
                    ));
                }
            }
        }
        // Equality of an immediate with another tagged value already takes
        // one comparison. Decode only when we have arithmetic to combine.
        if !self.word_frame
            && ![left, right].iter().any(|v| {
                matches!(v.kind, ExprKind::Binary(..) | ExprKind::Unary(..)) || field_word(v)
            })
        {
            return None;
        }
        let a = self.word_operand(left);
        let b = self.word_operand(right);
        Some(Value::condition(
            self.instruction(format!("icmp {predicate} i64 {a}, {b}")),
        ))
    }

    pub(super) fn word_operator(&mut self, op: Binary, a: &str, b: &str) -> String {
        // Choose an opcode only. This is not an assertion that overflow
        // cannot occur. Never add nsw/nuw to these operations.
        let op = match op {
            Binary::Wrap64(w) => w.exact(),
            op => op,
        };
        let name = match op {
            Binary::Add => "add",
            Binary::Subtract => "sub",
            Binary::Multiply => "mul",
            Binary::BitAnd => "and",
            Binary::BitOr => "or",
            Binary::BitXor => "xor",
            Binary::FloorDivide | Binary::Modulo => {
                let safe = self.word_divisor(a, b);
                return self.body.small_division(op, a, &safe, true, None);
            }
            Binary::LeftShift | Binary::RightShift => {
                let negative = self.instruction(format!("icmp slt i64 {b}, 0"));
                self.word_guard(&negative, "imre_i64_negative_shift");
                let large = self.instruction(format!("icmp uge i64 {b}, 64"));
                if op == Binary::RightShift {
                    let safe = self.instruction(format!("select i1 {large}, i64 63, i64 {b}"));
                    return self.instruction(format!("ashr i64 {a}, {safe}"));
                }
                let safe = self.instruction(format!("and i64 {b}, 63"));
                let shifted = self.instruction(format!("shl i64 {a}, {safe}"));
                return self.instruction(format!("select i1 {large}, i64 0, i64 {shifted}"));
            }
            _ => unreachable!("unsupported signed word operation"),
        };
        self.instruction(format!("{name} i64 {a}, {b}"))
    }

    pub(super) fn word_builtin(&mut self, op: &Builtin, args: &[Expr]) -> Option<String> {
        Some(match (op, args) {
            (Builtin::Len, [list]) if self.word_frame && list.ty == Type::ListInt => {
                let slot = crate::policy::arrays::receiver(list).unwrap();
                self.word_functions.arrays(self.word_frame_id)[slot].to_string()
            }
            (
                Builtin::ListGet(_)
                | Builtin::ListGetStable(_)
                | Builtin::ListGetBounded { .. }
                | Builtin::SequenceGetInBounds,
                [list, index],
            ) if self.word_frame && list.ty == Type::ListInt => {
                self.word_array_read(op, list, index)
            }
            (
                Builtin::ListSum | Builtin::DictSumValues | Builtin::CounterTotal,
                [obj, rest @ ..],
            ) if rest.is_empty() || matches!(rest, [x] if x.ty == Type::Int) => {
                // Evaluate start before reading any element. It may mutate
                // the object, rebind its source, or throw.
                let object = self.operand(obj);
                let start = rest
                    .first()
                    .map_or_else(|| "0".to_owned(), |x| self.word_operand(x));
                let function = if matches!(op, Builtin::ListSum) {
                    "imre_list_sum_word"
                } else {
                    "imre_dict_sum_word"
                };
                let result = self.instruction(format!(
                    "call i64 @{function}(ptr {}, i64 {start})",
                    object.value.operand
                ));
                self.release_operand(&object);
                result
            }
            (Builtin::ListSliceSum, [obj, start, stop, step]) => {
                // A fused slice captures its subtotal *before* any start
                // expression. Its optional bounds retain the slice ABI.
                let [list, lo, hi, by] = [obj, start, stop, step].map(|x| self.operand(x));
                let result = self.at_builtin_origin(op, |e| {
                    e.checked_instruction(format!(
                        "call i64 @imre_list_slice_sum_word(ptr {}, i64 {}, i64 {}, i64 {})",
                        list.value.operand, lo.value.operand, hi.value.operand, by.value.operand
                    ))
                });
                for input in [list, lo, hi, by] {
                    self.release_operand(&input);
                }
                result
            }
            (Builtin::Sumprod, [x, y]) if x.ty == Type::ListInt && y.ty == Type::ListInt => {
                let a = self.operand(x);
                let b = self.operand(y);
                let result = self.at_builtin_origin(op, |e| {
                    e.checked_instruction(format!(
                        "call i64 @imre_sumprod_word(ptr {}, ptr {})",
                        a.value.operand, b.value.operand
                    ))
                });
                self.release_operand(&a);
                self.release_operand(&b);
                result
            }
            (Builtin::WordField(field), [owner]) => {
                let owner = self.operand(owner);
                let slot = self.field_pointer(&owner.value, *field);
                let word = self.instruction(format!("load i64, ptr {slot}"));
                self.release_operand(&owner);
                word
            }
            (Builtin::IntegerPower, [base, exp, rest @ ..])
                if base.ty == Type::Int && exp.ty == Type::Int =>
            {
                let a = self.word_operand(base);
                let b = self.word_operand(exp);
                // pow() supplies an explicit or default None modulus. Preserve
                // evaluation of an effectful expression returning None.
                for arg in rest {
                    debug_assert!(arg.ty == Type::None);
                    let value = self.operand(arg);
                    self.release_operand(&value);
                }
                self.output.local_helper("word_power", POWER);
                self.instruction(format!("call i64 @word_power(i64 {a}, i64 {b})"))
            }
            (Builtin::IntHash, [x]) if x.ty == Type::Int => {
                let a = self.word_operand(x);
                let residue = self.instruction(format!("srem i64 {a}, 2305843009213693951"));
                let special = self.instruction(format!("icmp eq i64 {residue}, -1"));
                self.instruction(format!("select i1 {special}, i64 -2, i64 {residue}"))
            }
            (Builtin::Abs, [x]) if x.ty == Type::Int => {
                let a = self.word_operand(x);
                let negative = self.instruction(format!("icmp slt i64 {a}, 0"));
                let negated = self.instruction(format!("sub i64 0, {a}"));
                self.instruction(format!("select i1 {negative}, i64 {negated}, i64 {a}"))
            }
            (Builtin::Int(_), [x]) if x.ty == Type::Int => self.word_operand(x),
            (Builtin::Int(_), [x]) if x.ty == Type::Bool => {
                let input = self.operand(x);
                let result = self.instruction(format!("zext i1 {} to i64", input.value.operand));
                self.release_operand(&input);
                result
            }
            (Builtin::Int(_), [x, ..]) => {
                let (symbol, ty) = match (x.ty, args.len()) {
                    (Type::Str, 1) => ("parse", "ptr"),
                    (Type::Str, 2) if args[1].tagged_integer_literal() == Some(16) => {
                        ("parse_hex", "ptr")
                    }
                    (Type::Bytes, 1) => ("parse_bytes", "ptr"),
                    (Type::Float, 1) => ("from_float", "double"),
                    _ => return None,
                };
                let input = self.operand(x);
                let result = self.at_builtin_origin(op, |e| {
                    e.checked_instruction(format!(
                        "call i64 @imre_i64_{symbol}({ty} {})",
                        input.value.operand
                    ))
                });
                self.release_operand(&input);
                result
            }
            _ => return None,
        })
    }
}

// The frontend separates negative integer powers (which return float).
// Exponentiation by squaring takes at most 64 steps on the integer path.
const POWER: &str = "
define internal i64 @word_power(i64 %base, i64 %exponent) {
entry:
  br label %loop
loop:
  %n = phi i64 [%exponent, %entry], [%next, %step]
  %x = phi i64 [%base, %entry], [%square, %step]
  %p = phi i64 [1, %entry], [%product, %step]
  %done = icmp eq i64 %n, 0
  br i1 %done, label %exit, label %step
step:
  %odd = trunc i64 %n to i1
  %multiplied = mul i64 %p, %x
  %product = select i1 %odd, i64 %multiplied, i64 %p
  %square = mul i64 %x, %x
  %next = lshr i64 %n, 1
  br label %loop
exit:
  ret i64 %p
}
";
