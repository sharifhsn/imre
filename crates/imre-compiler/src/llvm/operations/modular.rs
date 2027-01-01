//! Exact low bits of integer arithmetic, even if an intermediate exceeds i64.
use super::{Binary, Builtin, Emitter, Expr, ExprKind, Statement, Type, UnaryOp, Value};
use crate::llvm::remainder_mask;
use std::collections::BTreeMap;

/// A nonnegative tagged mask makes every bit above bit 61 unobservable.
fn projection(expr: &Expr) -> Option<(&Expr, i64)> {
    let ExprKind::Binary(op, a, b, ..) = &expr.kind else {
        return None;
    };
    if expr.ty != Type::Int {
        return None;
    }
    match op {
        Binary::BitAnd => [(a, b), (b, a)].into_iter().find_map(|(input, literal)| {
            let mask = literal.tagged_integer_literal()?;
            (mask >= 0).then_some((input.as_ref(), mask))
        }),
        Binary::Modulo => Some((a, remainder_mask(b.tagged_integer_literal()?)?)),
        _ => None,
    }
}

/// These operations commute with reduction modulo 2^64. A right shift,
/// division, or comparison could bring discarded bits back into the result.
enum Word {
    Constant(i64),
    Local(usize),
    Binary(&'static str, Box<Word>, Box<Word>),
}

impl Word {
    fn parse<'a>(expr: &'a Expr, leaves: &mut BTreeMap<usize, &'a Expr>) -> Option<Self> {
        if expr.ty != Type::Int {
            return None;
        }
        if let Some(n) = expr.tagged_integer_literal() {
            return Some(Self::Constant(n));
        }
        match &expr.kind {
            ExprKind::Local(slot) => {
                leaves.insert(*slot, expr);
                Some(Self::Local(*slot))
            }
            ExprKind::Binary(op, a, b, ..) => {
                let opcode = match op {
                    Binary::Add => "add",
                    Binary::Subtract => "sub",
                    Binary::Multiply => "mul",
                    Binary::BitAnd => "and",
                    Binary::BitOr => "or",
                    Binary::BitXor => "xor",
                    Binary::LeftShift if (0..64).contains(&b.tagged_integer_literal()?) => "shl",
                    _ => return None,
                };
                Some(Self::Binary(
                    opcode,
                    Box::new(Self::parse(a, leaves)?),
                    Box::new(Self::parse(b, leaves)?),
                ))
            }
            _ => None,
        }
    }

    /// Recognize a*x+b in the same wrapping ring as emit(). Reject other
    /// locals, in particular the changing loop index. A zero coefficient
    /// after wrapping is also a constant in this ring.
    fn affine(&self, state: usize) -> Option<(i64, i64)> {
        match self {
            Self::Constant(n) => Some((0, *n)),
            Self::Local(slot) => (*slot == state).then_some((1, 0)),
            Self::Binary(op, lhs, rhs) => {
                let (a, b) = lhs.affine(state)?;
                let (c, d) = rhs.affine(state)?;
                match *op {
                    "add" => Some((a.wrapping_add(c), b.wrapping_add(d))),
                    "sub" => Some((a.wrapping_sub(c), b.wrapping_sub(d))),
                    "mul" if a == 0 => Some((b.wrapping_mul(c), b.wrapping_mul(d))),
                    "mul" if c == 0 => Some((a.wrapping_mul(d), b.wrapping_mul(d))),
                    "shl" if c == 0 => Some((a.wrapping_shl(d as u32), b.wrapping_shl(d as u32))),
                    _ => None,
                }
            }
        }
    }

    fn emit(&self, e: &mut Emitter<'_, '_>, inputs: &BTreeMap<usize, String>) -> String {
        match self {
            Self::Constant(n) => n.to_string(),
            Self::Local(slot) => inputs[slot].clone(),
            Self::Binary(op, a, b) => {
                let left = a.emit(e, inputs);
                let right = b.emit(e, inputs);
                // Wrapping is intentional. Neither nsw nor nuw is valid here.
                e.instruction(format!("{op} i64 {left}, {right}"))
            }
        }
    }
}

enum Reduction {
    Mask(i64),
    Modulus(usize),
}

/// Every Word operation preserves congruence modulo 2^k. For a low k-bit
/// mask we can project once when publishing the batch. Holes in a sparse
/// mask can affect higher retained bits on the next step.
fn step_mask(mask: i64) -> i64 {
    if mask & (mask + 1) == 0 { -1 } else { mask }
}

/// The indexed pull used by `for item in data`, then a sequence of pure
/// updates to a single integer. Only the final update may discard high bits.
struct ByteFold<'a> {
    source: usize,
    cursor: usize,
    item: usize,
    state: usize,
    reduction: Reduction,
    steps: Vec<Word>,
    invariants: BTreeMap<usize, &'a Expr>,
}

impl<'a> ByteFold<'a> {
    fn recognize(test: &Expr, body: &'a [Statement]) -> Option<Self> {
        let [
            Statement::Assign(item, get),
            Statement::Assign(cursor, next),
            updates @ ..,
        ] = body
        else {
            return None;
        };
        let ExprKind::Builtin(Builtin::BytesGet, args) = &get.kind else {
            return None;
        };
        let [
            Expr {
                kind: ExprKind::Local(source),
                ty: Type::Bytes,
            },
            Expr {
                kind: ExprKind::Local(index),
                ..
            },
        ] = args.as_slice()
        else {
            return None;
        };
        let (Statement::Assign(state, result), prefix) = updates.split_last()? else {
            return None;
        };
        if index != cursor
            || item == cursor
            || state == cursor
            || state == item
            || result.ty != Type::Int
            || !test.tests_index_before_len(*source, *cursor)
            || next.local_integer_offset() != Some((*cursor, 1))
        {
            return None;
        }
        let (input, reduction) = match &result.kind {
            ExprKind::Binary(Binary::Modulo, input, divisor, ..)
                if let ExprKind::Local(slot) = divisor.kind
                    && divisor.ty == Type::Int
                    && ![*item, *state, *cursor].contains(&slot) =>
            {
                (input.as_ref(), Reduction::Modulus(slot))
            }
            _ => {
                let (input, mask) = projection(result)?;
                (input, Reduction::Mask(mask))
            }
        };
        let mut invariants = BTreeMap::new();
        let mut steps = Vec::new();
        for stmt in prefix {
            let Statement::Assign(dst, value) = stmt else {
                return None;
            };
            if dst != state {
                return None;
            }
            steps.push(Word::parse(value, &mut invariants)?);
        }
        steps.push(Word::parse(input, &mut invariants)?);
        invariants.remove(item)?;
        invariants.remove(state)?;
        if invariants.contains_key(cursor) {
            return None;
        }
        Some(Self {
            source: *source,
            cursor: *cursor,
            item: *item,
            state: *state,
            reduction,
            steps,
            invariants,
        })
    }
}

impl Emitter<'_, '_> {
    pub(in crate::llvm) fn decode_i64(&mut self, value: &Value) -> String {
        if value.small_integer {
            self.instruction(format!("ashr i64 {}, 1", value.operand))
        } else {
            self.output.local_helper("low_word", LOW_WORD);
            self.instruction(format!("call i64 @low_word(i64 {})", value.operand))
        }
    }

    pub(in crate::llvm) fn encode_i64(&mut self, word: &str) -> Value {
        self.output.local_helper("wrap_word", WRAP_WORD);
        Value {
            ty: Type::Int,
            operand: self.instruction(format!("call i64 @wrap_word(i64 {word})")),
            small_integer: false,
        }
    }

    fn decode_slot(&mut self, slot: usize) -> String {
        let word = self.borrow_slot(slot);
        self.instruction(format!("ashr i64 {}, 1", word.operand))
    }

    fn low_words(&mut self, leaves: BTreeMap<usize, &Expr>) -> BTreeMap<usize, String> {
        leaves
            .into_iter()
            .map(|(slot, expr)| {
                let word = self.borrow_slot(slot);
                let raw = if word.small_integer || self.ranges.integer(expr).is_some() {
                    self.instruction(format!("ashr i64 {}, 1", word.operand))
                } else {
                    self.output.local_helper("low_word", LOW_WORD);
                    self.instruction(format!("call i64 @low_word(i64 {})", word.operand))
                };
                (slot, raw)
            })
            .collect()
    }

    /// Isolate the least significant set bit, optionally followed by one
    /// addition or subtraction. Repeated loads must refer to the very same
    /// local. A global, subscription, walrus or call may change between reads.
    pub(super) fn low_bit_operands(expr: &Expr) -> Option<(usize, bool, bool)> {
        if expr.ty != Type::Int {
            return None;
        }
        let (base, mask, subtract) = match &expr.kind {
            ExprKind::Binary(op @ (Binary::Add | Binary::Subtract), base, mask, _) => {
                (Some(base.as_ref()), mask.as_ref(), *op == Binary::Subtract)
            }
            ExprKind::Binary(Binary::BitAnd, ..) => (None, expr, false),
            _ => return None,
        };
        let ExprKind::Binary(Binary::BitAnd, a, b, _) = &mask.kind else {
            return None;
        };
        let local = |x: &Expr| match x.kind {
            ExprKind::Local(i) if x.ty == Type::Int => Some(i),
            _ => None,
        };
        let same = |x: &Expr, neg: &Expr| {
            let ExprKind::Unary(UnaryOp::USub, y) = &neg.kind else {
                return None;
            };
            let slot = local(x)?;
            (local(y) == Some(slot)).then_some(slot)
        };
        let slot = same(a, b).or_else(|| same(b, a))?;
        if base.is_some_and(|x| local(x) != Some(slot)) {
            return None;
        }
        Some((slot, base.is_some(), subtract))
    }

    pub(super) fn lowest_bit(&mut self, expr: &Expr) -> Option<Value> {
        let (slot, update, subtract) = Self::low_bit_operands(expr)?;
        self.output
            .local_helper("int_low_bit", include_str!("low_bit.ll"));
        let word = self.borrow_slot(slot);
        let operand = self.instruction(format!(
            "call i64 @int_low_bit(i64 {}, i1 {update}, i1 {subtract})",
            word.operand
        ));
        Some(self.owned(Value {
            ty: Type::Int,
            operand,
            small_integer: false,
        }))
    }

    pub(super) fn masked_integer(&mut self, expr: &Expr) -> Option<Value> {
        let (input, mask) = projection(expr)?;
        if !matches!(input.kind, ExprKind::Binary(..)) {
            return None;
        }
        let mut leaves = BTreeMap::new();
        let tree = Word::parse(input, &mut leaves)?;
        let inputs = self.low_words(leaves);
        let result = tree.emit(self, &inputs);
        let raw = self.instruction(format!("and i64 {result}, {mask}"));
        Some(self.tag_small(&raw))
    }

    /// The ordinary iteration handles empty input, arbitrary seeds and errors
    /// such as division by zero. Extend it by at most 256 bytes before the
    /// next interrupt check. All three changed locals are small on this path.
    pub(super) fn masked_bytes(&mut self, test: &Expr, body: &[Statement]) {
        if !self.module.source_frames.is_empty() {
            return;
        }
        let Some(plan) = ByteFold::recognize(test, body) else {
            return;
        };
        let cursor = self.borrow_slot(plan.cursor).operand;
        let mut ready = self.instruction(format!("trunc i64 {cursor} to i1"));
        let (mask, per_step) = match plan.reduction {
            Reduction::Mask(mask) => (mask.to_string(), step_mask(mask)),
            Reduction::Modulus(slot) => {
                let word = self.borrow_slot(slot).operand;
                let small = self.instruction(format!("trunc i64 {word} to i1"));
                let divisor = self.instruction(format!("ashr i64 {word}, 1"));
                let positive = self.instruction(format!("icmp sgt i64 {divisor}, 0"));
                let mask = self.instruction(format!("sub i64 {divisor}, 1"));
                let bits = self.instruction(format!("and i64 {divisor}, {mask}"));
                let power = self.instruction(format!("icmp eq i64 {bits}, 0"));
                for check in [small, positive, power] {
                    ready = self.instruction(format!("and i1 {ready}, {check}"));
                }
                (mask, -1)
            }
        };
        // The source stays rooted throughout the batch. A logical shift also
        // sends negative indices to the ordinary Python indexing path.
        let bytes = self.borrow_slot(plan.source).operand;
        let size = self.entry_alloca("i64");
        let data = self.instruction(format!(
            "call ptr @imre_bytes_span(ptr {bytes}, ptr {size})"
        ));
        let len = self.instruction(format!("load i64, ptr {size}"));
        let start = self.instruction(format!("lshr i64 {cursor}, 1"));
        let fits = self.instruction(format!("icmp ule i64 {len}, 4611686018427387903"));
        let more = self.instruction(format!("icmp ult i64 {start}, {len}"));
        let bound = self.instruction(format!("and i1 {fits}, {more}"));
        let run = self.instruction(format!("and i1 {ready}, {bound}"));
        let [enter, step, save, done] = std::array::from_fn(|_| self.label());
        self.branch(&run, &enter, &done);
        self.start(&enter);
        let mut inputs = self.low_words(plan.invariants);
        let seed = self.decode_slot(plan.state);
        let limit = self.instruction(format!("add nuw i64 {start}, 256"));
        let full = self.instruction(format!("icmp ult i64 {limit}, {len}"));
        let end = self.instruction(format!("select i1 {full}, i64 {limit}, i64 {len}"));
        self.jump(&step);
        self.start(&step);
        let next = self.body.name("%byte_next");
        let updated = self.body.name("%byte_state");
        let index = self.instruction(format!("phi i64 [{start}, %{enter}], [{next}, %{step}]"));
        let mut state =
            self.instruction(format!("phi i64 [{seed}, %{enter}], [{updated}, %{step}]"));
        let ptr = self.instruction(format!(
            "getelementptr inbounds i8, ptr {data}, i64 {index}"
        ));
        let byte = self.instruction(format!("load i8, ptr {ptr}, align 1"));
        let item = self.instruction(format!("zext i8 {byte} to i64"));
        inputs.insert(plan.item, item.clone());
        for update in plan.steps {
            inputs.insert(plan.state, state);
            state = update.emit(self, &inputs);
        }
        self.line(format!("{updated} = and i64 {state}, {per_step}"));
        self.line(format!("{next} = add nuw i64 {index}, 1"));
        let finished = self.instruction(format!("icmp eq i64 {next}, {end}"));
        self.branch(&finished, &save, &step);
        self.start(&save);
        let raw = self.instruction(format!("and i64 {updated}, {mask}"));
        for (slot, raw) in [(plan.state, raw), (plan.cursor, end), (plan.item, item)] {
            let value = self.tag_small(&raw);
            self.store_with_previous_small(slot, &value, true);
        }
        self.jump(&done);
        self.start(&done);
    }

    /// Called after the ordinary body of a proven-small unit-step range. The
    /// first assignment handles arbitrary seeds, and its mask proves that all
    /// subsequent accumulator values are immediate. Empty ranges never enter.
    pub(super) fn masked_recurrence(
        &mut self,
        body: &[Statement],
        target: usize,
        cursor: usize,
        stop: usize,
    ) {
        let [Statement::Assign(state, rhs)] = body else {
            return;
        };
        let state = *state;
        if state == target || !self.module.source_frames.is_empty() {
            return;
        }
        let Some((input, mask)) = projection(rhs) else {
            return;
        };
        let mut leaves = BTreeMap::new();
        let Some(tree) = Word::parse(input, &mut leaves) else {
            return;
        };
        if leaves.remove(&state).is_none() {
            return;
        }
        leaves.remove(&target);
        // Only these two slots can change in the pure single-assignment loop.
        let mut inputs = self.low_words(leaves);

        // Keep the accumulator and index unboxed between interrupt checks.
        // Publish both locals and the hidden cursor before any exception edge.
        let [check, poll, enter, step, save, done] = std::array::from_fn(|_| self.label());
        self.jump(&check);
        self.start(&check);
        let current = self.decode_slot(cursor);
        let limit = self.decode_slot(stop);
        let first = self.instruction(format!("add nsw i64 {current}, 1"));
        let more = self.instruction(format!("icmp slt i64 {first}, {limit}"));
        self.branch(&more, &poll, &done);
        self.start(&poll);
        self.check_interrupt();
        self.jump(&enter);
        self.start(&enter);
        let last = self.instruction(format!("sub nsw i64 {limit}, 1"));
        let seed = self.decode_slot(state);
        let low_bits = mask & (mask + 1) == 0;
        let (end, updated) = if low_bits && let Some((a, b)) = tree.affine(state) {
            // Two tagged endpoints differ by at most i64::MAX. Exponentiation
            // takes at most 63 iterations, less than a normal polling batch.
            self.output.local_helper("affine_power", AFFINE_POWER);
            let count = self.instruction(format!("sub nsw i64 {last}, {current}"));
            let result = self.instruction(format!(
                "call i64 @affine_power(i64 {seed}, i64 {count}, i64 {a}, i64 {b})"
            ));
            (last, result)
        } else {
            let bound = self.instruction(format!("add nsw i64 {current}, 256"));
            let full = self.instruction(format!("icmp slt i64 {bound}, {last}"));
            let end = self.instruction(format!("select i1 {full}, i64 {bound}, i64 {last}"));
            self.jump(&step);
            self.start(&step);
            let next = self.body.name("%masked_next");
            let updated = self.body.name("%masked_state");
            let index = self.instruction(format!("phi i64 [{first}, %{enter}], [{next}, %{step}]"));
            let value =
                self.instruction(format!("phi i64 [{seed}, %{enter}], [{updated}, %{step}]"));
            inputs.insert(target, index.clone());
            inputs.insert(state, value);
            let result = tree.emit(self, &inputs);
            // Every Word operation preserves congruence modulo 2^k. For a low
            // k-bit mask, project only when publishing the batch. Holes in a
            // sparse mask can affect higher retained bits on the next step.
            let step_mask = if low_bits { -1 } else { mask };
            self.line(format!("{updated} = and i64 {result}, {step_mask}"));
            self.line(format!("{next} = add nsw i64 {index}, 1"));
            let finished = self.instruction(format!("icmp eq i64 {index}, {end}"));
            self.branch(&finished, &save, &step);
            self.start(&save);
            (end, updated)
        };
        let raw = if low_bits {
            self.instruction(format!("and i64 {updated}, {mask}"))
        } else {
            updated
        };
        let value = self.tag_small(&raw);
        let index = self.tag_small(&end);
        self.store_with_previous_small(state, &value, true);
        self.store_with_previous_small(target, &index, true);
        self.store_with_previous_small(cursor, &index, true);
        self.jump(&check);
        self.start(&done);
    }
}

// Apply T(x) = a*x+b once for each set bit, squaring T between bits.
// Wrapping composition is exact modulo any contiguous low-bit projection.
// The caller has already run the first iteration and proven count > 0.
const AFFINE_POWER: &str = "
define internal i64 @affine_power(i64 %seed, i64 %count, i64 %scale, i64 %bias) alwaysinline {
entry:
  br label %power
power:
  %n = phi i64 [ %count, %entry ], [ %rest, %power ]
  %a = phi i64 [ %scale, %entry ], [ %square, %power ]
  %b = phi i64 [ %bias, %entry ], [ %offset, %power ]
  %x = phi i64 [ %seed, %entry ], [ %next, %power ]
  %odd = trunc i64 %n to i1
  %product = mul i64 %a, %x
  %applied = add i64 %product, %b
  %next = select i1 %odd, i64 %applied, i64 %x
  %square = mul i64 %a, %a
  %scaled = mul i64 %a, %b
  %offset = add i64 %scaled, %b
  %rest = lshr i64 %n, 1
  %done = icmp eq i64 %rest, 0
  br i1 %done, label %exit, label %power
exit:
  ret i64 %next
}
";

// Preserve the high signed bit even though immediates have only 63 bits.
// The wide arm constructs one canonical integer from tagged zero and the
// signed result. Dropping the bit or attaching nsw would both be incorrect.
// The runtime's 10 tag omits the leading bit of a positive signed
// word in [2^62, 2^63). It is immediate, just like an odd tagged value.
// Only the most-negative quarter of the i64 domain needs an owner here.
pub(in crate::llvm) const WRAP_WORD: &str = "
define internal i64 @wrap_word(i64 %raw) alwaysinline {
  %bits = shl i64 %raw, 1
  %back = ashr i64 %bits, 1
  %fits = icmp eq i64 %back, %raw
  br i1 %fits, label %small, label %wide
small:
  %tagged = or i64 %bits, 1
  ret i64 %tagged
wide:
  %positive = icmp sge i64 %raw, 0
  br i1 %positive, label %extended, label %negative
extended:
  %payload = shl i64 %raw, 2
  %immediate = or i64 %payload, 2
  ret i64 %immediate
negative:
  %owner = call i64 @imre_int_offset(i64 1, i64 %raw)
  ret i64 %owner
}
";

pub(in crate::llvm) const LOW_WORD: &str = "
define internal i64 @low_word(i64 %value) alwaysinline {
  %tag = trunc i64 %value to i1
  br i1 %tag, label %small, label %wide
small:
  %raw = ashr i64 %value, 1
  ret i64 %raw
wide:
  %second = and i64 %value, 2
  %extended = icmp ne i64 %second, 0
  br i1 %extended, label %positive, label %owner
positive:
  %payload = lshr i64 %value, 2
  %immediate = or i64 %payload, 4611686018427387904
  ret i64 %immediate
owner:
  %low = call i64 @imre_int_low_word(i64 %value)
  ret i64 %low
}
";

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn isolate_only_an_unchanged_integer_local() {
        for (update, matched) in [
            ("x & -x", true),
            ("-x & x", true),
            ("x + (x & -x)", true),
            ("x - (-x & x)", true),
            ("x & -y", false),
            ("x & -(x := y)", false),
        ] {
            let source = format!("def isolate(x: int, y: int) -> int:\n    return {update}\n");
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(llvm.contains("call i64 @int_low_bit("), matched, "{update}");
        }
    }

    #[test]
    fn only_pure_low_bit_recurrences_batch() {
        for (update, batched) in [
            ("(x * x - i) & 4294967295", true),
            ("255 & (x + i)", true),
            ("(x * x + 1) % 256", true),
            ("(x * x >> 9) & 255", false),
            ("(x << 64) & 255", false),
            ("(x << -1) & 255", false),
            ("(x * x // 5) & 255", false),
            ("(x * x) % 255", false),
            ("(x * x) & -2", false),
            ("(x * x) & 18446744073709551615", false),
        ] {
            let source = format!(
                "def mix(x: int, n: int) -> int:\n    for i in range(n):\n        x = {update}\n    return x\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(llvm.contains("%masked_state"), batched, "{update}");
        }
    }

    #[test]
    fn compose_only_index_independent_affine_low_bits() {
        for (update, composed) in [
            ("(x * 13 + 7) & 65535", true),
            ("255 & (7 - 5 * x)", true),
            ("((x << 3) + x) % 256", true),
            ("(x * x + 2) & 255", false),
            ("(x * 3 + i) & 255", false),
            ("(x * 3 + 1) & 253", false),
            ("(x ^ 13) & 255", false),
        ] {
            let source = format!(
                "def mix(x: int, n: int) -> int:\n    for i in range(n):\n        x = {update}\n    return x\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call i64 @affine_power("),
                composed,
                "{update}"
            );
        }
    }

    #[test]
    fn only_pure_masked_byte_updates_batch() {
        for (update, batched) in [
            ("x = (x * 3 + b) & 255", true),
            ("x = x ^ b\n        x = x * 7 % m", true),
            ("x = (x + b) % 255", false),
            ("x = (x + b) % b", false),
            ("x = (x + b) % x", false),
            ("x = ((x >> 1) + b) & 255", false),
            ("m = m + 1\n        x = (x + b) % m", false),
            ("print(b)\n        x = (x + b) & 255", false),
        ] {
            let source = format!(
                "def mix(data: bytes, x: int, m: int) -> int:\n    for b in data:\n        {update}\n    return x\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(llvm.contains("%byte_state"), batched, "{update}");
        }
    }

    #[test]
    fn known_small_inputs_can_wrap_under_a_mask_without_a_loop() {
        let source =
            "def square(x: int) -> int:\n    y = x & 1099511627775\n    return (y * y) & 65535\n";
        let llvm = compile(source, &CompileOptions::default()).unwrap();
        assert!(!llvm.contains("call i64 @int_mul("));
        assert!(llvm.contains(" = mul i64 "));
    }
}
