//! Summarize integer additions over successive ordinals in a counted loop.
use super::{Emitter, Value};
use crate::ir::{Binary, Builtin, Expr, ExprKind, Function, Statement, Type};
use ruff_python_ast::CmpOp;

const MAX_SMALL: i64 = (1_i64 << 62) - 1;

/// A nonnegative contribution of the form `scale * ordinal + offset`.
#[derive(Clone, Copy, Default)]
struct Affine {
    scale: i32,
    offset: i32,
}

impl Affine {
    /// Bound every coefficient, including those of intermediate expressions.
    fn add(self, rhs: Self) -> Option<Self> {
        Some(Self {
            scale: self.scale.checked_add(rhs.scale)?,
            offset: self.offset.checked_add(rhs.offset)?,
        })
    }

    /// Only multiplication by a nonnegative constant preserves the affine form.
    fn times(self, factor: i32) -> Option<Self> {
        Some(Self {
            scale: self.scale.checked_mul(factor)?,
            offset: self.offset.checked_mul(factor)?,
        })
    }
}

/// Lengths of immutable literals initialized before the first control-flow statement.
pub(super) fn literal_lengths(function: &Function, writes: &[u8]) -> Vec<(usize, i32)> {
    let mut lengths = Vec::new();
    for statement in &function.body {
        let Statement::Assign(slot, value) = statement else {
            break;
        };
        if writes[*slot] != 1 || function.params.contains(slot) {
            continue;
        }
        let length = match &value.kind {
            ExprKind::Str(text) => text.chars().count(),
            ExprKind::Bytes(bytes) => bytes.len(),
            _ => continue,
        };
        if let Ok(length) = i32::try_from(length) {
            lengths.push((*slot, length));
        }
    }
    lengths
}

struct Reduction<'a> {
    target: usize,
    lengths: &'a [(usize, i32)],
    values: Vec<(usize, Scalar)>,
    scope_budget: usize,
    max_ordinal: i64,
    sum: Option<usize>,
    increment: Affine,
    cycle: Cycle,
}

/// The number of occurrences or the accumulated bonus over one complete period.
#[derive(Clone, Copy)]
struct Cycle {
    period: i64,
    count: i64,
}

/// When the optional leading arm is skipped, neither boolean can
/// change. Both the induction slot and the sole output are integers.
struct Conditional {
    guard: Option<usize>,
    flag: usize,
    yes: i64,
    no: i64,
}

/// The part of a scalar needed to evaluate this iteration's contributions.
#[derive(Clone, Copy)]
enum Scalar {
    Integer(Affine),
    Predicate(Cycle),
    Length(i32),
    Cleared,
}

/// Return the affine coefficients and the largest ordinal that keeps every intermediate tagged.
pub(super) fn bounded_ordinal(target: usize, expression: &Expr) -> Option<(i32, i32, i64)> {
    let mut proof = Reduction::new(target, &[]);
    let affine = proof.expression(expression)?;
    Some((affine.scale, affine.offset, proof.max_ordinal))
}

impl<'a> Reduction<'a> {
    /// Start a proof with the induction variable and any known literal lengths.
    fn new(target: usize, lengths: &'a [(usize, i32)]) -> Self {
        Self {
            target,
            lengths,
            values: Vec::new(),
            scope_budget: 32,
            max_ordinal: MAX_SMALL,
            sum: None,
            increment: Affine::default(),
            cycle: Cycle {
                period: 1,
                count: 0,
            },
        }
    }

    /// A move or cleanup shadows earlier facts, including a literal's initial length.
    fn local(&self, slot: usize) -> Option<Scalar> {
        self.values
            .iter()
            .rev()
            .find(|(id, _)| *id == slot)
            .map(|&(_, value)| value)
            .or_else(|| {
                self.lengths
                    .iter()
                    .find(|(id, _)| *id == slot)
                    .map(|&(_, length)| Scalar::Length(length))
            })
    }

    /// Record a scalar write without replacing the range index or accumulator.
    fn write(&mut self, slot: usize, value: Scalar) -> Option<()> {
        if slot == self.target || self.sum == Some(slot) || self.values.len() >= 64 {
            return None;
        }
        self.values.push((slot, value));
        Some(())
    }

    /// Only scalar cleanups with no observable destructor may be skipped.
    fn clear(&mut self, slot: usize, locals: &[Type]) -> Option<()> {
        if !matches!(
            locals[slot],
            Type::Int | Type::Bool | Type::Str | Type::Bytes
        ) {
            return None;
        }
        self.write(slot, Scalar::Cleared)
    }

    /// Resolve a scalar only after it was initialized in this iteration.
    fn expression(&mut self, expr: &Expr) -> Option<Affine> {
        if expr.ty != Type::Int {
            return None;
        }
        let value = match &expr.kind {
            ExprKind::Local(slot) if *slot == self.target => Some(Affine {
                scale: 1,
                offset: 0,
            }),
            ExprKind::Local(slot) => match self.local(*slot)? {
                Scalar::Integer(value) => Some(value),
                _ => None,
            },
            ExprKind::Int(text) => Some(Affine {
                scale: 0,
                offset: text.parse::<i32>().ok().filter(|&n| n >= 0)?,
            }),
            ExprKind::Builtin(Builtin::Len, args) => {
                let [arg] = args.as_slice() else { return None };
                let ExprKind::Local(slot) = arg.kind else {
                    return None;
                };
                let Scalar::Length(offset) = self.local(slot)? else {
                    return None;
                };
                Some(Affine { scale: 0, offset })
            }
            ExprKind::Binary(op, a, b, ..) => {
                let a = self.expression(a)?;
                let b = self.expression(b)?;
                match op {
                    Binary::Add => a.add(b),
                    Binary::Multiply if a.scale == 0 => b.times(a.offset),
                    Binary::Multiply if b.scale == 0 => a.times(b.offset),
                    _ => None,
                }
            }
            _ => None,
        }?;
        // An intermediate may have a larger coefficient than its use (for example, x * 0).
        if value.scale != 0 {
            let limit = (MAX_SMALL - i64::from(value.offset)) / i64::from(value.scale);
            self.max_ordinal = self.max_ordinal.min(limit);
        }
        Some(value)
    }

    /// Count equal or unequal residues in a full cycle, independently of its starting ordinal.
    fn predicate(&self, expr: &Expr) -> Option<Cycle> {
        if let ExprKind::Local(slot) = expr.kind {
            return match self.local(slot)? {
                Scalar::Predicate(flag) => Some(flag),
                _ => None,
            };
        }
        let ExprKind::Compare(values, ops) = &expr.kind else {
            return None;
        };
        let ([lhs, rhs], [op]) = (values.as_slice(), ops.as_slice()) else {
            return None;
        };
        let ExprKind::Binary(Binary::Modulo, index, divisor, ..) = &lhs.kind else {
            return None;
        };
        if !matches!(index.kind, ExprKind::Local(i) if i == self.target) {
            return None;
        }
        let (ExprKind::Int(p), ExprKind::Int(r)) = (&divisor.kind, &rhs.kind) else {
            return None;
        };
        let period = p.parse::<i64>().ok().filter(|p| (1..=1023).contains(p))?;
        let residue = r.parse::<i64>().ok()?;
        let hits = i64::from((0..period).contains(&residue));
        let count = match op {
            CmpOp::Eq => hits,
            CmpOp::NotEq => period - hits,
            _ => return None,
        };
        Some(Cycle { period, count })
    }

    /// All additions must read and update the same accumulator.
    fn addend(&mut self, slot: usize, rhs: &Expr) -> Option<Affine> {
        let ExprKind::Binary(Binary::Add, previous, value, ..) = &rhs.kind else {
            return None;
        };
        if !matches!(previous.kind, ExprKind::Local(id) if id == slot)
            || self.sum.is_some_and(|id| id != slot)
            || self.values.iter().any(|(id, _)| *id == slot)
            || slot == self.target
            || rhs.ty != Type::Int
        {
            return None;
        }
        self.sum = Some(slot);
        self.expression(value)
    }

    /// Conditional contributions must be nonnegative constants.
    fn bonus(&mut self, arm: &[Statement]) -> Option<i64> {
        let mut bonus = 0i64;
        for statement in arm {
            let Statement::Assign(slot, rhs) = statement else {
                return None;
            };
            let value = self.addend(*slot, rhs)?;
            if value.scale != 0 {
                return None;
            }
            bonus = bonus.checked_add(i64::from(value.offset))?;
        }
        Some(bonus)
    }

    /// A successful first-iteration query often leaves just a boolean
    /// controlling an integer update. Never execute or speculate the query
    /// here. The scalar loop must still execute it whenever the guard is set.
    fn conditional(&mut self, body: &[Statement]) -> Option<Conditional> {
        let boolean = |e: &Expr| match e.kind {
            ExprKind::Local(i) if e.ty == Type::Bool => Some(i),
            _ => None,
        };
        let (guard, tail) = match body {
            [one] => (None, one),
            [Statement::If(test, _, other), last] if other.is_empty() => {
                (Some(boolean(test)?), last)
            }
            _ => return None,
        };
        let Statement::If(test, yes, no) = tail else {
            return None;
        };
        Some(Conditional {
            guard,
            flag: boolean(test)?,
            yes: self.bonus(yes)?,
            no: self.bonus(no)?,
        })
    }

    /// Accept only scalar temporaries, accumulator additions and bounded periodic tests.
    fn statement(&mut self, stmt: &Statement, locals: &[Type]) -> Option<()> {
        match stmt {
            Statement::If(test, yes, no) => {
                let cycle = self.predicate(test)?;
                if self.cycle.period != 1 && self.cycle.period != cycle.period {
                    return None;
                }
                let yes = self.bonus(yes)?;
                let no = self.bonus(no)?;
                self.cycle.count = self
                    .cycle
                    .count
                    .checked_mul(cycle.period / self.cycle.period)?
                    .checked_add(yes.checked_mul(cycle.count)?)?
                    .checked_add(no.checked_mul(cycle.period - cycle.count)?)?;
                self.cycle.period = cycle.period;
            }
            Statement::Scope { body, clear } => {
                self.scope_budget = self
                    .scope_budget
                    .checked_sub(1 + body.len() + clear.len())?;
                for stmt in body {
                    self.statement(stmt, locals)?;
                }
                for &slot in clear {
                    self.clear(slot, locals)?;
                }
            }
            Statement::Move(to, from) if to != from && locals[*to] == locals[*from] => {
                let value = self.local(*from)?;
                if matches!(value, Scalar::Cleared) {
                    return None;
                }
                self.clear(*from, locals)?;
                self.write(*to, value)?;
            }
            Statement::Clear(slot) => self.clear(*slot, locals)?,
            Statement::Assign(slot, rhs) if *slot != self.target && locals[*slot] == rhs.ty => {
                if matches!(&rhs.kind, ExprKind::Binary(Binary::Add,a,_, ..) if matches!(a.kind, ExprKind::Local(id) if id==*slot))
                {
                    let value = self.addend(*slot, rhs)?;
                    self.increment = self.increment.add(value)?;
                } else {
                    let value = match rhs.ty {
                        Type::Int => Scalar::Integer(self.expression(rhs)?),
                        Type::Bool => Scalar::Predicate(self.predicate(rhs)?),
                        Type::Str | Type::Bytes => {
                            let ExprKind::Local(source) = rhs.kind else {
                                return None;
                            };
                            let Scalar::Length(length) = self.local(source)? else {
                                return None;
                            };
                            Scalar::Length(length)
                        }
                        _ => return None,
                    };
                    self.write(*slot, value)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
}

impl Emitter<'_, '_> {
    /// Combine complete periods between interrupt polls, then publish live locals in the scalar body.
    pub(super) fn advance_affine(
        &mut self,
        body: &[Statement],
        target: usize,
        cursor: usize,
        stop: usize,
        dynamic_step: Option<usize>,
    ) {
        if !self.module.source_frames.is_empty() {
            return;
        }
        if body.len() > 32 {
            return;
        }
        let mut plan = Reduction::new(target, &self.affine_literal_lengths);
        let conditional = if body
            .iter()
            .all(|s| plan.statement(s, &self.locals).is_some())
        {
            None
        } else {
            // The ordinary proof may already have accumulated a partial
            // contribution. Discard it before trying the invariant case.
            plan = Reduction::new(target, &self.affine_literal_lengths);
            let Some(condition) = plan.conditional(body) else {
                return;
            };
            Some(condition)
        };
        let period = plan.cycle.period;
        let max_start = plan.max_ordinal - period;
        let scale = i64::from(plan.increment.scale) * period;
        let constant = i64::from(plan.increment.offset) * period + scale * (period - 1) / 2;
        let Some(offset) = constant.checked_add(plan.cycle.count) else {
            return;
        };
        let Some(sum) = plan.sum else {
            return;
        };
        if self.locals[sum] != Type::Int {
            return;
        }
        let at = self.borrow_slot(cursor);
        let end = self.borrow_slot(stop);
        let total = self.borrow_slot(sum);
        let (helper, definition, extent) = if period == 1 {
            (
                "imre_affine_fixed_prefix",
                AFFINE_FIXED_PREFIX,
                String::new(),
            )
        } else {
            (
                "imre_affine_range_prefix",
                AFFINE_RANGE_PREFIX,
                format!("i64 {period}, i64 {}, ", 1023 / period),
            )
        };
        self.output
            .local_helper("imre_affine_checked_prefix", AFFINE_CHECKED_PREFIX);
        self.output.local_helper(helper, definition);
        let resume = self.label();
        // A stored range can have either sign and an arbitrary-precision
        // stride. Only the exact tagged +1 admits this prefix formula.
        if let Some(step) = dynamic_step {
            let step = self.borrow_slot(step);
            let unit = self.instruction(format!("icmp eq i64 {}, 3", step.operand));
            let check = self.label();
            self.branch(&unit, &check, &resume);
            self.start(&check);
        }
        // Even the most negative tagged initial value has at most i64::MAX room.
        // Later periods only grow, so bypass the helper when one cannot fit.
        if let Some(limit) = (i64::MAX - offset).checked_div(scale)
            && limit < max_start
        {
            let in_range =
                self.instruction(format!("icmp ule i64 {}, {}", at.operand, 2 * limit + 1));
            let check = self.label();
            self.branch(&in_range, &check, &resume);
            self.start(&check);
        }
        let offset = if let Some(condition) = conditional {
            if let Some(guard) = condition.guard {
                let active = self.borrow_slot(guard);
                let skip = self.label();
                self.branch(&active.operand, &resume, &skip);
                self.start(&skip);
            }
            // A skipped arm must leave a boxed integer untouched, including
            // its identity. Keep that case on the original path.
            let tagged = self.instruction(format!("trunc i64 {} to i1", total.operand));
            let count = self.label();
            self.branch(&tagged, &count, &resume);
            self.start(&count);
            let flag = self.borrow_slot(condition.flag);
            self.instruction(format!(
                "select i1 {}, i64 {}, i64 {}",
                flag.operand, condition.yes, condition.no
            ))
        } else {
            offset.to_string()
        };
        let prefix = self.instruction(format!(
            "call {{i64,i64}} @{helper}(i64 {}, i64 {}, i64 {}, {extent}i64 {scale}, i64 {offset}, i64 {max_start})",
            at.operand, end.operand, total.operand
        ));
        let next = self.instruction(format!("extractvalue {{i64,i64}} {prefix}, 0"));
        let skip = self.instruction(format!("icmp ne i64 {next}, 0"));
        let fast = self.label();
        self.branch(&skip, &fast, &resume);
        self.start(&fast);
        let partial = self.instruction(format!("extractvalue {{i64,i64}} {prefix}, 1"));
        // The cursor stays tagged. Replacing the accumulator may release a boxed integer.
        for (slot, operand, tagged) in [(cursor, next, true), (sum, partial, false)] {
            self.store_with_previous_small(
                slot,
                &Value {
                    ty: Type::Int,
                    operand,
                    small_integer: tagged,
                },
                tagged,
            );
        }
        self.jump(&resume);
        self.start(&resume);
    }
}

const AFFINE_FIXED_PREFIX: &str = r"
; The scalar body publishes live locals after each prefix. Keep the unit period
; constant even in modules that also emit longer periods.
define internal {i64,i64} @imre_affine_fixed_prefix(i64 %at, i64 %end, i64 %total, i64 %scale, i64 %offset, i64 %max_start) noinline nounwind {
  %result = call {i64,i64} @imre_affine_checked_prefix(i64 %at, i64 %end, i64 %total, i64 1, i64 1023, i64 %scale, i64 %offset, i64 %max_start)
  ret {i64,i64} %result
}
";

const AFFINE_RANGE_PREFIX: &str = r"
define internal {i64,i64} @imre_affine_range_prefix(i64 %at, i64 %end, i64 %total, i64 %period, i64 %periods_per_poll, i64 %scale, i64 %offset, i64 %max_start) noinline nounwind {
  %result = call {i64,i64} @imre_affine_checked_prefix(i64 %at, i64 %end, i64 %total, i64 %period, i64 %periods_per_poll, i64 %scale, i64 %offset, i64 %max_start)
  ret {i64,i64} %result
}
";

const AFFINE_CHECKED_PREFIX: &str = r#"
; Sum n consecutive period contributions. n spans fewer than 2^30 rows, so its triangular count fits in i64.
define internal i128 @imre_affine_period_sum(i64 %n, i128 %initial, i128 %first, i128 %difference) alwaysinline nounwind memory(none) {
  %previous = sub i64 %n, 1
  %product = mul i64 %n, %previous
  %pairs = lshr i64 %product, 1
  %count = zext i64 %n to i128
  %weight = zext i64 %pairs to i128
  %linear = mul i128 %count, %first
  %quadratic = mul i128 %weight, %difference
  %delta = add i128 %linear, %quadratic
  %sum = add i128 %initial, %delta
  ret i128 %sum
}

; Return the first pending poll, or zero when all polls were clear. Keeping the
; subtotal outside this loop prevents strength reduction from rebuilding it here.
; Unrolling reduces loop branches while preserving every volatile poll.
define internal i64 @imre_affine_poll_prefix(i64 %polls) noinline nounwind {
entry:
  %none = icmp eq i64 %polls, 0
  br i1 %none, label %complete, label %poll
poll:
  %number = phi i64 [ 1, %entry ], [ %next, %clear ]
  %tripped = load atomic volatile i8, ptr @imre_signal_tripped monotonic, align 1
  %pending = icmp ne i8 %tripped, 0
  br i1 %pending, label %interrupt, label %clear
clear:
  %next = add i64 %number, 1
  %all = icmp eq i64 %number, %polls
  br i1 %all, label %complete, label %poll, !llvm.loop !2
interrupt:
  ret i64 %number
complete:
  ret i64 0
}

!2 = distinct !{!2, !{!"llvm.loop.unroll.count", i32 8}}

define internal {i64,i64} @imre_affine_checked_prefix(i64 %at, i64 %end, i64 %total, i64 %period, i64 %periods_per_poll, i64 %scale, i64 %offset, i64 %max_start) alwaysinline nounwind {
  %tags = and i64 %at, %end
  %small = trunc i64 %tags to i1
  %tagged = trunc i64 %total to i1
  %i = ashr i64 %at, 1
  %stop = ashr i64 %end, 1
  ; For a boxed accumulator, reduce a tagged delta and add it once on exit.
  %unboxed = ashr i64 %total, 1
  %sum = select i1 %tagged, i64 %unboxed, i64 0
  %bounded = icmp ule i64 %i, %max_start
  %last = add i64 %i, %period
  %within = icmp slt i64 %last, %stop
  %valid = and i1 %small, %bounded
  %chunk = and i1 %valid, %within
  br i1 %chunk, label %check_sum, label %fallback
check_sum:
  %a = zext i64 %scale to i128
  %b = zext i64 %offset to i128
  %x = zext i64 %i to i128
  %linear = mul i128 %x, %a
  %delta = add i128 %linear, %b
  %initial = sext i64 %sum to i128
  %first_sum = add i128 %initial, %delta
  %first_fits = icmp sle i128 %first_sum, 4611686018427387903
  br i1 %first_fits, label %range, label %fallback
range:
  %extent = zext i64 %period to i128
  %difference = mul i128 %a, %extent
  %max_end = add i64 %max_start, %period
  %last_index = sub i64 %stop, 1
  %range_first = icmp slt i64 %last_index, %max_end
  %limit = select i1 %range_first, i64 %last_index, i64 %max_end
  %span = sub i64 %limit, %i
  %available = udiv i64 %span, %period
  %max_periods = shl i64 %periods_per_poll, 20
  %short = icmp ult i64 %available, %max_periods
  %capped = select i1 %short, i64 %available, i64 %max_periods
  ; Every later contribution is at least the first. Use the remaining room to
  ; avoid repeated halvings when only a few large contributions fit.
  %room = sub i64 4611686018427387903, %sum
  %first = trunc i128 %delta to i64
  %positive = icmp ne i64 %first, 0
  %divisor = select i1 %positive, i64 %first, i64 1
  %capacity = udiv i64 %room, %divisor
  %less = icmp ult i64 %capacity, %capped
  %limited = and i1 %positive, %less
  %candidate = select i1 %limited, i64 %capacity, i64 %capped
  br label %bound
; Terms are nonnegative, so the final subtotal bounds every earlier prefix.
; Fewer than 2^30 rows with i32 coefficients and tagged ordinals fit in i128.
bound:
  %periods = phi i64 [ %candidate, %range ], [ %half, %shrink ]
  %planned = call i128 @imre_affine_period_sum(i64 %periods, i128 %initial, i128 %delta, i128 %difference)
  %fits = icmp sle i128 %planned, 4611686018427387903
  br i1 %fits, label %ready, label %shrink
shrink:
  %half = lshr i64 %periods, 1
  %empty = icmp eq i64 %half, 0
  br i1 %empty, label %fallback, label %bound
ready:
  %before_last = sub i64 %periods, 1
  %polls = udiv i64 %before_last, %periods_per_poll
  %interrupted = call i64 @imre_affine_poll_prefix(i64 %polls)
  %clear = icmp eq i64 %interrupted, 0
  br i1 %clear, label %success, label %interrupt
interrupt:
  %done = mul i64 %interrupted, %periods_per_poll
  %partial = call i128 @imre_affine_period_sum(i64 %done, i128 %initial, i128 %delta, i128 %difference)
  br label %success
success:
  %length = phi i64 [ %periods, %ready ], [ %done, %interrupt ]
  %subtotal = phi i128 [ %planned, %ready ], [ %partial, %interrupt ]
  %distance = mul i64 %length, %period
  %ordinal = add i64 %i, %distance
  %tag = shl i64 %ordinal, 1
  %new_at = or i64 %tag, 1
  %n = trunc i128 %subtotal to i64
  %shift = shl i64 %n, 1
  %new_total = or i64 %shift, 1
  br i1 %tagged, label %finish, label %boxed
boxed:
  %combined = call i64 @imre_int_binary(i64 %total, i64 %new_total, i32 0)
  br label %finish
finish:
  %result = phi i64 [ %new_total, %success ], [ %combined, %boxed ]
  %r0 = insertvalue {i64,i64} zeroinitializer, i64 %new_at, 0
  %r = insertvalue {i64,i64} %r0, i64 %result, 1
  ret {i64,i64} %r
fallback:
  ret {i64,i64} zeroinitializer
}
"#;

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn conditional_counts_require_a_stable_test_and_one_integer_output() {
        for (body, accepted) in [
            ("if flag:\n            s += 3", true),
            (
                "if flag:\n            s += 2\n        else:\n            s += 5",
                true,
            ),
            (
                "if first:\n            first = False\n            flag = i < 2\n        if flag:\n            s += 1",
                true,
            ),
            (
                "if flag:\n            s += 3\n            flag = False",
                false,
            ),
            ("if flag:\n            s += i", false),
            (
                "if flag:\n            s += 3\n        else:\n            n += 1",
                false,
            ),
            ("if s < 8:\n            s += 1", false),
        ] {
            let source = format!(
                "def count(s: int, n: int, flag: bool, first: bool) -> int:\n    for i in range(n):\n        {body}\n    return s\n"
            );
            let llvm = compile(&source, &CompileOptions::default()).unwrap();
            assert_eq!(
                llvm.contains("call {i64,i64} @imre_affine_fixed_prefix("),
                accepted,
                "{body}"
            );
        }
    }
}
