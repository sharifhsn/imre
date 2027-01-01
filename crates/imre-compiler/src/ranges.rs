//! Conservative integer intervals over the checked, immutable IR.
//!
//! Facts describe values at their evaluation points, not mutable heap locations.
//! Calls cannot rebind a caller's integer locals, but every field, list item, and
//! user-function result starts unknown. A final native pass can use a
//! closed proof covering every writer of a particular field and argument.
//! Container lengths have a storage-size
//! bound, but no relationship to a container's later length is retained. Indexed
//! accesses must keep checking current bounds, including after alias mutation.

mod native;

use ruff_python_ast::CmpOp;
use ruff_python_ast::UnaryOp;
use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;

use crate::ir::{Binary, Builtin, Compare, Expr, ExprKind, Function, Module, Statement, Type};

const MIN_SMALL: i128 = -(1_i128 << 62);
const MAX_SMALL: i128 = (1_i128 << 62) - 1;
// The 64-bit runtime asserts that list slots and mapping entries occupy at least
// eight bytes. Rust allocations cannot exceed isize::MAX bytes, including their
// Vec buffers.
pub(crate) const MAX_LIST_LEN: i128 = (1_i128 << 60) - 1;
const WIDENING_POINTS: [i128; 7] = [MIN_SMALL, -MAX_LIST_LEN, -1, 0, 1, MAX_LIST_LEN, MAX_SMALL];

/// A value guaranteed to use the runtime's canonical tagged-small representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct IntRange {
    pub min: i64,
    pub max: i64,
}

impl IntRange {
    pub(crate) fn fits_u32(self) -> bool {
        self.min >= 0 && self.max <= i64::from(u32::MAX)
    }
}

/// Expression identities remain valid while the analyzed functions are borrowed.
/// Missing facts, including unreachable or arbitrary-precision expressions, must
/// use the ordinary checked lowering path.
#[derive(Default)]
pub(crate) struct RangeFacts<'ir> {
    intervals: IntegerFacts,
    native: native::Bounds,
    cursors: HashMap<*const Statement, Interval>,
    guarded_entries: HashMap<*const Statement, Vec<bool>>,
    ir: PhantomData<&'ir Function>,
}

#[derive(Default)]
pub(crate) struct IntegerFacts(HashMap<*const Expr, Interval>);

impl IntegerFacts {
    /// Looks up an expression at its original position in the analyzed IR.
    pub(crate) fn get(&self, expression: &Expr) -> Option<IntRange> {
        self.0.get(&std::ptr::from_ref(expression))?.small()
    }
}

impl RangeFacts<'_> {
    /// Records old owners known to be immediate on every incoming edge.
    pub(crate) fn starts_small(&self, statement: &Statement, slot: usize) -> bool {
        self.guarded_entries
            .get(&std::ptr::from_ref(statement))
            .is_some_and(|values| values[slot])
    }

    pub(crate) fn integer(&self, expression: &Expr) -> Option<IntRange> {
        self.intervals.get(expression)
    }

    /// Unlike a proof for a particular read, this holds for the old
    /// contents of a field at any replacement, even through an alias.
    pub(crate) fn small_field(&self, owner: Type, field: usize) -> bool {
        self.native.field_value(owner, field).small().is_some()
    }

    /// A rewrite may query these facts only on original expressions before moving them.
    pub(crate) fn into_original_integers(self) -> IntegerFacts {
        self.intervals
    }

    /// Covers the independent range cursor's initial value and final increment,
    /// including zero iterations. A proof also guarantees that all captured
    /// start/stop/step arguments are small and the step has a nonzero fixed sign.
    pub(crate) fn range_cursor(&self, statement: &Statement) -> Option<IntRange> {
        self.cursors.get(&std::ptr::from_ref(statement))?.small()
    }

    /// Keeps the identities of proven loops for an in-place rewrite. Callers may
    /// query only original statements that have not yet been moved or replaced.
    pub(crate) fn into_small_cursors(self) -> HashSet<*const Statement> {
        self.cursors
            .into_iter()
            .filter_map(|(statement, interval)| interval.small().map(|_| statement))
            .collect()
    }

    /// Finds slots whose initial value and every possible replacement are small.
    /// Parameters start unknown; other integer slots start at the emitter's zero.
    /// Inspecting even unreachable writes makes missing expression facts reject
    /// eligibility. Move edges propagate unknown ownership through temporary
    /// chains, while Clear and a Move's source reset only introduce zero.
    pub(crate) fn small_locals(&self, function: &Function) -> Vec<bool> {
        if function.has_expression_bindings() {
            return vec![false; function.locals.len()];
        }
        let mut small = function
            .locals
            .iter()
            .map(|ty| *ty == Type::Int)
            .collect::<Vec<_>>();
        for &parameter in &function.params {
            small[parameter] = false;
        }
        self.small_replacements(&function.body, small)
    }

    /// Finds integer slots that stay small after checking their incoming owners.
    pub(crate) fn checked_small_slots(
        &self,
        body: &[Statement],
        locals: &[Type],
        existing: &[bool],
    ) -> Vec<usize> {
        let mut small = existing.to_vec();
        crate::ir::walk_writes(body, |slot, _| small[slot] |= locals[slot] == Type::Int);
        self.small_replacements(body, small)
            .into_iter()
            .enumerate()
            .filter_map(|(slot, proven)| (proven && !existing[slot]).then_some(slot))
            .collect()
    }

    fn small_replacements(&self, body: &[Statement], mut small: Vec<bool>) -> Vec<bool> {
        let mut moves = Vec::new();
        crate::ir::walk_statements(body, &mut |statement| match statement {
            Statement::Assign(slot, value) => small[*slot] &= self.integer(value).is_some(),
            Statement::UnpackSplitInts { items, .. } => {
                for &slot in items {
                    small[slot] = false;
                }
            }
            Statement::Move(target, source) => moves.push((*source, *target)),
            Statement::IterNext {
                key,
                value,
                ready,
                kind,
                ..
            } => {
                if !matches!(
                    kind,
                    crate::ir::IterNextKind::CodePoint | crate::ir::IterNextKind::Utf8Byte
                ) {
                    small[*key] = false;
                }
                if let Some(value) = value {
                    small[*value] = false;
                }
                small[*ready] = false;
            }
            // The cursor proof covers the final increment as well as the yielded target.
            Statement::For {
                target,
                cursor,
                stop,
                step,
                ..
            } if self.range_cursor(statement).is_none() => {
                for &slot in [target, cursor, stop, step] {
                    small[slot] = false;
                }
            }
            _ => {}
        });
        crate::ir::propagate_copy_facts(&mut small, &moves);
        small
    }
}

/// Computes facts after ownership-preserving IR rewrites have finished. Loop
/// bodies are recorded only after their entry invariant reaches a fixed point.
pub(crate) fn analyze(module: &Module) -> RangeFacts<'_> {
    with_inputs(
        module.functions.iter().chain([&module.entry]),
        global_bounds(module),
        native::Bounds::default(),
    )
}

/// Run only on the final, closed module. A rewrite that moved or synthesized
/// a call could otherwise invalidate the set of proven incoming operands.
pub(crate) fn analyze_native(module: &Module) -> RangeFacts<'_> {
    let local = analyze(module);
    if !module
        .class_fields
        .iter()
        .flatten()
        .any(|&ty| ty == Type::Int || module.types.payload(ty) == Some(Type::Int))
        || module.has_threads()
    {
        return local;
    }
    let bounds = native::infer(module, &local);
    if bounds.is_empty() {
        return local;
    }
    drop(local);
    with_inputs(
        module.functions.iter().chain([&module.entry]),
        global_bounds(module),
        bounds,
    )
}

fn global_bounds(module: &Module) -> Vec<Interval> {
    let functions = module.functions.iter().chain([&module.entry]);
    if !module.globals.contains(&Type::Int) {
        return Vec::new();
    }
    // A module slot is zero before initialization and again during teardown.
    // Include every writer, even in callbacks, dead branches and nested scopes.
    // A single nonliteral store makes the slot unknown for the entire module.
    let mut globals = vec![Interval::exact(0); module.globals.len()];
    for function in functions.clone() {
        crate::ir::walk_expressions(&function.body, &mut |expression| {
            if let ExprKind::Builtin(
                Builtin::GlobalSet(slot) | Builtin::MutableGlobalSet(slot),
                args,
            ) = &expression.kind
                && module.globals[*slot] == Type::Int
            {
                let stored = match args.as_slice() {
                    [
                        Expr {
                            kind: ExprKind::Int(value),
                            ty: Type::Int,
                            ..
                        },
                    ] => literal(value),
                    _ => Interval::UNKNOWN,
                };
                globals[*slot] = globals[*slot].join(stored);
            }
        });
    }
    globals
}

pub(crate) fn analyze_functions<'ir>(
    functions: impl Iterator<Item = &'ir Function>,
) -> RangeFacts<'ir> {
    with_inputs(functions, Vec::new(), native::Bounds::default())
}

fn literal(value: &str) -> Interval {
    value
        .parse::<i128>()
        .map(Interval::exact)
        .unwrap_or(Interval::UNKNOWN)
}

fn with_inputs<'ir>(
    functions: impl Iterator<Item = &'ir Function>,
    globals: Vec<Interval>,
    bounds: native::Bounds,
) -> RangeFacts<'ir> {
    let mut analyzer = Analyzer {
        globals,
        bounds,
        ..Analyzer::default()
    };
    for (id, function) in functions.enumerate() {
        analyzer.function(function, id);
    }
    RangeFacts {
        intervals: IntegerFacts(analyzer.intervals),
        native: analyzer.bounds,
        cursors: analyzer.cursors,
        guarded_entries: analyzer.guarded_entries,
        ir: PhantomData,
    }
}

/// A rewrite can query these bounds until it moves or replaces the original expressions.
pub(crate) fn integer_bounds(function: &Function) -> IntegerFacts {
    let mut analyzer = Analyzer::default();
    analyzer.function(function, 0);
    IntegerFacts(analyzer.intervals)
}

/// Recover exact-operation fast paths. A wrapped result always fits i64;
/// the proof must instead use the mathematical result of its two operands.
/// Only change the operation in place, keeping all fact keys valid.
pub(crate) fn simplify_wraps(module: &mut Module) {
    let facts = analyze(module).into_original_integers();
    for f in module.functions.iter_mut().chain([&mut module.entry]) {
        crate::ir::walk_expressions_mut(&mut f.body, &mut |value| {
            if let ExprKind::Binary(op, left, right, _) = &mut value.kind
                && let Binary::Wrap64(wrap) = *op
                && let Some(a) = facts.0.get(&std::ptr::from_ref(left.as_ref()))
                && let Some(b) = facts.0.get(&std::ptr::from_ref(right.as_ref()))
                && a.binary(wrap.exact(), *b).signed_word().is_some()
            {
                *op = wrap.exact();
            }
        });
    }
}

/// An absent endpoint denotes infinity. Checked i128 arithmetic discards bounds
/// on analysis overflow; it never truncates Python's arbitrary-precision values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Interval {
    min: Option<i128>,
    max: Option<i128>,
}

impl Interval {
    const UNKNOWN: Self = Self {
        min: None,
        max: None,
    };

    fn exact(value: i128) -> Self {
        Self {
            min: Some(value),
            max: Some(value),
        }
    }

    fn bounded(min: i128, max: i128) -> Self {
        Self {
            min: Some(min),
            max: Some(max),
        }
    }

    fn singleton(self) -> Option<i128> {
        (self.min == self.max).then_some(self.min).flatten()
    }

    fn signed_word(self) -> Option<Self> {
        (self.min? >= i128::from(i64::MIN) && self.max? <= i128::from(i64::MAX)).then_some(self)
    }

    fn small(self) -> Option<IntRange> {
        let (min, max) = (self.min?, self.max?);
        (min >= MIN_SMALL && max <= MAX_SMALL).then_some(IntRange {
            min: min as i64,
            max: max as i64,
        })
    }

    fn join(self, other: Self) -> Self {
        Self {
            min: self.min.zip(other.min).map(|(a, b)| a.min(b)),
            max: self.max.zip(other.max).map(|(a, b)| a.max(b)),
        }
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let result = Self {
            min: match (self.min, other.min) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            max: match (self.max, other.max) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        };
        if result
            .min
            .zip(result.max)
            .is_some_and(|(min, max)| min > max)
        {
            None
        } else {
            Some(result)
        }
    }

    /// Widen only expanding bounds, using a finite set of useful ABI thresholds.
    /// For example, a nonnegative heap cursor widens to MAX_LIST_LEN before its
    /// `2 * cursor + 1 < count` guard narrows the body again.
    fn widen(self, other: Self) -> Self {
        let joined = self.join(other);
        Self {
            min: if joined.min == self.min {
                self.min
            } else {
                joined.min.and_then(|min| {
                    WIDENING_POINTS
                        .into_iter()
                        .rev()
                        .find(|&point| point <= min)
                })
            },
            max: if joined.max == self.max {
                self.max
            } else {
                joined
                    .max
                    .and_then(|max| WIDENING_POINTS.into_iter().find(|&point| point >= max))
            },
        }
    }

    fn negate(self) -> Self {
        Self {
            min: self.max.and_then(i128::checked_neg),
            max: self.min.and_then(i128::checked_neg),
        }
    }

    fn binary(self, op: Binary, other: Self) -> Self {
        match op {
            Binary::Add => Self {
                min: self.min.zip(other.min).and_then(|(a, b)| a.checked_add(b)),
                max: self.max.zip(other.max).and_then(|(a, b)| a.checked_add(b)),
            },
            Binary::Subtract => self.binary(Binary::Add, other.negate()),
            Binary::Multiply => {
                if self.singleton() == Some(0) || other.singleton() == Some(0) {
                    return Self::exact(0);
                }
                let (Some(a), Some(b), Some(c), Some(d)) =
                    (self.min, self.max, other.min, other.max)
                else {
                    return Self::UNKNOWN;
                };
                let Some(products) = [
                    a.checked_mul(c),
                    a.checked_mul(d),
                    b.checked_mul(c),
                    b.checked_mul(d),
                ]
                .into_iter()
                .collect::<Option<Vec<_>>>() else {
                    return Self::UNKNOWN;
                };
                Self::bounded(
                    *products.iter().min().unwrap(),
                    *products.iter().max().unwrap(),
                )
            }
            Binary::FloorDivide => {
                let Some(divisor) = other.singleton().filter(|value| *value != 0) else {
                    return Self::UNKNOWN;
                };
                let (min, max) = if divisor > 0 {
                    (self.min, self.max)
                } else {
                    (self.max, self.min)
                };
                Self {
                    min: min.and_then(|value| divide(value, divisor, false)),
                    max: max.and_then(|value| divide(value, divisor, false)),
                }
            }
            Binary::Modulo => match other.singleton() {
                Some(divisor) if divisor > 0 => Self::bounded(0, divisor - 1),
                Some(divisor) if divisor < 0 => Self::bounded(divisor + 1, 0),
                _ => Self::UNKNOWN,
            },
            Binary::BitAnd | Binary::BitOr | Binary::BitXor => {
                if let (Some(left), Some(right)) = (self.singleton(), other.singleton()) {
                    return Self::exact(match op {
                        Binary::BitAnd => left & right,
                        Binary::BitOr => left | right,
                        Binary::BitXor => left ^ right,
                        _ => unreachable!(),
                    });
                }
                if matches!(op, Binary::BitAnd) {
                    if let (Some(min), Some(max)) = (self.min, self.max)
                        && min >= 0
                    {
                        return Self::bounded(0, max);
                    }
                    if let (Some(min), Some(max)) = (other.min, other.max)
                        && min >= 0
                    {
                        return Self::bounded(0, max);
                    }
                }
                let (Some(a), Some(b), Some(c), Some(d)) =
                    (self.min, self.max, other.min, other.max)
                else {
                    return Self::UNKNOWN;
                };
                if a >= 0 && c >= 0 {
                    let bits = 128 - b.max(d).leading_zeros();
                    return Self::bounded(0, i128::MAX >> (127 - bits));
                }
                if a >= MIN_SMALL && c >= MIN_SMALL && b <= MAX_SMALL && d <= MAX_SMALL {
                    Self::bounded(MIN_SMALL, MAX_SMALL)
                } else {
                    Self::UNKNOWN
                }
            }
            Binary::LeftShift => {
                let Some(shift) = other.singleton().filter(|&shift| (0..127).contains(&shift))
                else {
                    return Self::UNKNOWN;
                };
                let factor = 1_i128 << shift;
                Self {
                    min: self.min.and_then(|value| value.checked_mul(factor)),
                    max: self.max.and_then(|value| value.checked_mul(factor)),
                }
            }
            Binary::RightShift => {
                let Some(shift) = other.singleton().filter(|&shift| shift >= 0) else {
                    return Self::UNKNOWN;
                };
                Self {
                    min: self.min.map(|value| value >> shift.min(127)),
                    max: self.max.map(|value| value >> shift.min(127)),
                }
            }
            Binary::Wrap64(op) => self
                .binary(op.exact(), other)
                .signed_word()
                .unwrap_or_else(|| Self::bounded(i128::from(i64::MIN), i128::from(i64::MAX))),
            Binary::Power | Binary::MatrixMultiply | Binary::Divide => Self::UNKNOWN,
        }
    }
}

/// Signed division with Python's floor rounding, or ceiling for lower-bound
/// inversion. Zero and i128 overflow lose precision instead of affecting code.
fn divide(numerator: i128, denominator: i128, ceiling: bool) -> Option<i128> {
    let quotient = numerator.checked_div(denominator)?;
    let remainder = numerator.checked_rem(denominator)?;
    if remainder == 0 {
        Some(quotient)
    } else if (remainder > 0) == (denominator > 0) {
        quotient.checked_add(i128::from(ceiling))
    } else {
        quotient.checked_sub(i128::from(!ceiling))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State(Vec<Interval>);

impl State {
    fn unknown(count: usize) -> Self {
        Self(vec![Interval::UNKNOWN; count])
    }

    fn join(&self, other: &Self) -> Self {
        Self(
            self.0
                .iter()
                .zip(&other.0)
                .map(|(&a, &b)| a.join(b))
                .collect(),
        )
    }

    fn widen(&self, other: &Self) -> Self {
        Self(
            self.0
                .iter()
                .zip(&other.0)
                .map(|(&a, &b)| a.widen(b))
                .collect(),
        )
    }
}

fn merge(left: Option<State>, right: Option<State>) -> Option<State> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.join(&right)),
        (left, right) => left.or(right),
    }
}

/// Break and continue states belong to the nearest enclosing loop; returning
/// paths contribute no state to later statements or loop backedges.
#[derive(Default)]
struct Flow {
    next: Option<State>,
    breaks: Option<State>,
    continues: Option<State>,
    exhausts: Option<State>,
}

impl Flow {
    fn next(state: State) -> Self {
        Self {
            next: Some(state),
            ..Self::default()
        }
    }

    fn join(self, other: Self) -> Self {
        Self {
            next: merge(self.next, other.next),
            breaks: merge(self.breaks, other.breaks),
            continues: merge(self.continues, other.continues),
            exhausts: merge(self.exhausts, other.exhausts),
        }
    }
}

#[derive(Default)]
struct Analyzer {
    bounds: native::Bounds,
    globals: Vec<Interval>,
    intervals: HashMap<*const Expr, Interval>,
    cursors: HashMap<*const Statement, Interval>,
    guarded_entries: HashMap<*const Statement, Vec<bool>>,
    cleared: Vec<Interval>,
}

impl Analyzer {
    fn function(&mut self, function: &Function, id: usize) {
        // Named bindings can change source locals during comparison operands.
        // Compiler-owned scopes use explicit state transfers, but user binding
        // expressions retain the conservative generic integer path.
        if function.has_expression_bindings() {
            return;
        }
        // Match the emitter's cleanup-safe initial values. Exact integers use
        // tagged numeric zero; nullable integers instead use the absent word.
        self.cleared = function
            .locals
            .iter()
            .map(|ty| {
                if *ty == Type::Int {
                    Interval::exact(0)
                } else {
                    Interval::UNKNOWN
                }
            })
            .collect();
        let mut entry = State(self.cleared.clone());
        for &slot in &function.params {
            entry.0[slot] = self.bounds.param(id, slot);
        }
        self.block(&function.body, entry, true);
    }

    fn block<'s>(
        &mut self,
        statements: impl IntoIterator<Item = &'s Statement>,
        state: State,
        record: bool,
    ) -> Flow {
        let mut flow = Flow::next(state);
        for statement in statements {
            let Some(state) = flow.next.take() else { break };
            let current = self.statement(statement, state, record);
            flow.next = current.next;
            flow.breaks = merge(flow.breaks, current.breaks);
            flow.continues = merge(flow.continues, current.continues);
            flow.exhausts = merge(flow.exhausts, current.exhausts);
        }
        flow
    }

    fn statement(&mut self, statement: &Statement, mut state: State, record: bool) -> Flow {
        if record
            && let Statement::If(test, _, _) = statement
            && crate::list_specialization::is_window_range_guard(test)
        {
            let small = state
                .0
                .iter()
                .map(|value| value.small().is_some())
                .collect::<Vec<_>>();
            self.guarded_entries
                .entry(std::ptr::from_ref(statement))
                .and_modify(|entry| {
                    for (old, new) in entry.iter_mut().zip(&small) {
                        *old &= *new;
                    }
                })
                .or_insert(small);
        }
        match statement {
            Statement::Assign(slot, value) => {
                state.0[*slot] = self.expression(value, &mut state, record)
            }
            Statement::UnpackSplitInts {
                input,
                length,
                items,
                ..
            } => {
                self.expression(input, &mut state, record);
                // A default whitespace split can be empty.
                let min = i128::from(!matches!(input.kind, ExprKind::Builtin(Builtin::Split, _)));
                state.0[*length] = Interval::bounded(min, MAX_LIST_LEN);
                for &slot in items {
                    state.0[slot] = Interval::UNKNOWN;
                }
            }
            Statement::Move(target, source) => {
                let value = state.0[*source];
                state.0[*source] = self.cleared[*source];
                state.0[*target] = value;
            }
            Statement::Clear(slot) => state.0[*slot] = self.cleared[*slot],
            Statement::Scope { body, clear } => {
                let mut flow = self.block(body, state, record);
                for state in [
                    &mut flow.next,
                    &mut flow.breaks,
                    &mut flow.continues,
                    &mut flow.exhausts,
                ]
                .into_iter()
                .flatten()
                {
                    for &slot in clear {
                        state.0[slot] = self.cleared[slot];
                    }
                }
                return flow;
            }
            Statement::Try {
                body,
                handlers,
                orelse,
                finalbody,
            } => {
                let unknown = State::unknown(state.0.len());
                let mut flow = self.block(body, state, record);
                if let Some(next) = flow.next.take() {
                    flow = flow.join(self.block(orelse, next, record));
                }
                // A handler sees any completed prefix, not the normal exit.
                for handler in handlers {
                    flow = flow.join(self.block(&handler.body, unknown.clone(), record));
                }
                // Leaving a generator frame preserves locals on every exit from the step.
                if matches!(
                    finalbody.as_slice(),
                    [] | [Statement::Expr(Expr {
                        kind: ExprKind::Builtin(Builtin::GeneratorFrameLeave, _) | ExprKind::None,
                        ..
                    })]
                ) {
                    return flow;
                }
                // Finally may also run on return or an uncaught exception.
                let final_flow = self.block(finalbody, unknown.clone(), record);
                if final_flow.next.is_none() {
                    flow.next = None;
                }
                flow.breaks = merge(flow.breaks, final_flow.breaks);
                flow.continues = merge(flow.continues, final_flow.continues);
                flow.exhausts = merge(flow.exhausts, final_flow.exhausts);
                for state in [
                    &mut flow.next,
                    &mut flow.breaks,
                    &mut flow.continues,
                    &mut flow.exhausts,
                ]
                .into_iter()
                .flatten()
                {
                    *state = unknown.clone();
                }
                return flow;
            }
            Statement::IterNext {
                key,
                value,
                ready,
                kind,
                ..
            } => {
                // Exhaustion preserves the old output. Join it with the range
                // of integers produced by a successful pull.
                state.0[*key] = match kind {
                    crate::ir::IterNextKind::CodePoint => {
                        state.0[*key].join(Interval::bounded(0, 0x10ffff))
                    }
                    crate::ir::IterNextKind::Utf8Byte => {
                        state.0[*key].join(Interval::bounded(0, 255))
                    }
                    _ => Interval::UNKNOWN,
                };
                if let Some(value) = value {
                    state.0[*value] = Interval::UNKNOWN;
                }
                state.0[*ready] = Interval::bounded(0, 1);
            }
            Statement::SetItem(order, list, index, value) => {
                order.evaluate(list, index, value, |expr| {
                    self.expression(expr, &mut state, record)
                });
            }
            Statement::AugmentItem(list, index, _, value) => {
                self.expression(list, &mut state, record);
                self.expression(index, &mut state, record);
                self.expression(value, &mut state, record);
            }
            Statement::SetField(receiver, _, value) => {
                self.expression(value, &mut state, record);
                self.expression(receiver, &mut state, record);
            }
            Statement::AugmentField(receiver, _, _, value) => {
                self.expression(receiver, &mut state, record);
                self.expression(value, &mut state, record);
            }
            Statement::Expr(value) => {
                self.expression(value, &mut state, record);
            }
            Statement::Return(value) => {
                self.expression(value, &mut state, record);
                return Flow::default();
            }
            Statement::Raise(value) => {
                if let Some(value) = value {
                    self.expression(&value.exception, &mut state, record);
                    if let Some(cause) = &value.cause {
                        self.expression(cause, &mut state, record);
                    }
                }
                return Flow::default();
            }
            Statement::If(test, yes, no) => {
                self.expression(test, &mut state, record);
                let yes = self
                    .assume(test, true, state.clone())
                    .map(|state| self.block(yes, state, record))
                    .unwrap_or_default();
                let no = self
                    .assume(test, false, state)
                    .map(|state| self.block(no, state, record))
                    .unwrap_or_default();
                return yes.join(no);
            }
            Statement::While(test, body, orelse) => {
                return self.while_loop(test, body, orelse, state, record);
            }
            Statement::For {
                target,
                args,
                body,
                orelse,
                ..
            } => {
                let args = args
                    .iter()
                    .map(|arg| self.expression(arg, &mut state, record))
                    .collect::<Vec<_>>();
                if record {
                    let interval = cursor_values(&args).unwrap_or(Interval::UNKNOWN);
                    self.cursors
                        .entry(std::ptr::from_ref(statement))
                        .and_modify(|old| *old = old.join(interval))
                        .or_insert(interval);
                }
                return self.for_loop(*target, &args, body, orelse, state, record);
            }
            Statement::Break => {
                return Flow {
                    breaks: Some(state),
                    ..Flow::default()
                };
            }
            Statement::Continue => {
                return Flow {
                    continues: Some(state),
                    ..Flow::default()
                };
            }
            Statement::Exhaust => {
                return Flow {
                    exhausts: Some(state),
                    ..Flow::default()
                };
            }
        }
        Flow::next(state)
    }

    /// The entry and every normal/continue backedge must fit the invariant.
    /// A bounded iteration budget falls back to the universal invariant, never
    /// to an unproved partially converged approximation.
    fn while_loop(
        &mut self,
        test: &Expr,
        body: &[Statement],
        orelse: &[Statement],
        entry: State,
        record: bool,
    ) -> Flow {
        let mut header = entry.clone();
        for iteration in 0..64 {
            let mut tested = header.clone();
            self.expression(test, &mut tested, false);
            let body_flow = self
                .assume(test, true, tested)
                .map(|state| self.block(body, state, false))
                .unwrap_or_default();
            let back = merge(body_flow.next, body_flow.continues);
            let candidate = merge(Some(entry.clone()), back).unwrap();
            let widened = header.widen(&candidate);
            if widened == header {
                break;
            }
            header = if iteration == 63 {
                State::unknown(entry.0.len())
            } else {
                widened
            };
        }
        self.expression(test, &mut header, record);
        let body_flow = self
            .assume(test, true, header.clone())
            .map(|state| self.block(body, state, record))
            .unwrap_or_default();
        let exhausted = merge(self.assume(test, false, header), body_flow.exhausts);
        let mut flow = exhausted
            .map(|state| self.block(orelse, state, record))
            .unwrap_or_default();
        flow.next = merge(flow.next, body_flow.breaks);
        flow
    }

    /// Range arguments are snapshots evaluated before iteration. The visible
    /// target is reset from the independent cursor on every entry, even when the
    /// Python body reassigns it. Zero iterations preserve the incoming locals.
    fn for_loop(
        &mut self,
        target: usize,
        args: &[Interval],
        body: &[Statement],
        orelse: &[Statement],
        entry: State,
        record: bool,
    ) -> Flow {
        let Some(values) = range_values(args) else {
            return self.block(orelse, entry, record);
        };
        let mut header = entry.clone();
        for iteration in 0..64 {
            let mut body_state = header.clone();
            body_state.0[target] = values;
            let body_flow = self.block(body, body_state, false);
            let candidate = merge(
                Some(entry.clone()),
                merge(body_flow.next, body_flow.continues),
            )
            .unwrap();
            let widened = header.widen(&candidate);
            if widened == header {
                break;
            }
            header = if iteration == 63 {
                State::unknown(entry.0.len())
            } else {
                widened
            };
        }
        header.0[target] = values;
        let body_flow = self.block(body, header, record);
        let exhausted = merge(
            Some(entry),
            merge(
                body_flow.exhausts,
                merge(body_flow.next, body_flow.continues),
            ),
        )
        .unwrap();
        let mut flow = self.block(orelse, exhausted, record);
        flow.next = merge(flow.next, body_flow.breaks);
        flow
    }

    /// Evaluates children in Python order. Short-circuit successors receive only
    /// facts established by earlier tests; earlier operands keep their original
    /// ranges even when the successful comparison later narrows their locals.
    fn expression(&mut self, expression: &Expr, state: &mut State, record: bool) -> Interval {
        let result = match &expression.kind {
            ExprKind::Bind(..) => {
                unreachable!("expression writes bypass interval analysis")
            }
            ExprKind::Scope { body, value, clear } => {
                let flow = self.block(body, state.clone(), record);
                if let Some(next) = flow.next {
                    *state = next;
                    let value = self.expression(value, state, record);
                    for &slot in clear {
                        state.0[slot] = self.cleared[slot];
                    }
                    value
                } else {
                    // No normal successor can read the result. Keeping an
                    // unknown state also makes any enclosing dead path safe.
                    *state = State::unknown(state.0.len());
                    Interval::UNKNOWN
                }
            }
            ExprKind::Int(value) => literal(value),
            ExprKind::Bool(value) => Interval::exact(i128::from(*value)),
            ExprKind::Local(slot) => state.0[*slot],
            ExprKind::Binary(op, left, right, ..) => {
                let left = self.expression(left, state, record);
                let right = self.expression(right, state, record);
                if expression.ty == Type::Int {
                    left.binary(*op, right)
                } else {
                    Interval::UNKNOWN
                }
            }
            ExprKind::Unary(UnaryOp::UAdd, operand) => self.expression(operand, state, record),
            ExprKind::Unary(UnaryOp::Invert, operand) => self
                .expression(operand, state, record)
                .binary(Binary::BitXor, Interval::exact(-1)),
            ExprKind::Unary(UnaryOp::USub, value) => self.expression(value, state, record).negate(),
            ExprKind::Boolean(and, values) => {
                let mut current = Some(state.clone());
                let mut exits = None;
                for (index, value) in values.iter().enumerate() {
                    let Some(mut next) = current.take() else {
                        break;
                    };
                    self.expression(value, &mut next, record);
                    if index + 1 == values.len() {
                        exits = merge(exits, Some(next));
                    } else {
                        exits = merge(exits, self.assume(value, !and, next.clone()));
                        current = self.assume(value, *and, next);
                    }
                }
                *state = merge(exits, current).unwrap_or_else(|| State::unknown(state.0.len()));
                Interval::bounded(0, 1)
            }
            ExprKind::BooleanValue(and, left, right, predicate) => {
                let left_range = self.expression(left, state, record);
                let (stopped, right_state) = if let Some(predicate) = predicate {
                    state.0[predicate.receiver] = left_range;
                    self.expression(&predicate.condition, state, record);
                    state.0[predicate.receiver] = self.cleared[predicate.receiver];
                    (Some(state.clone()), Some(state.clone()))
                } else {
                    (
                        self.assume(left, !and, state.clone()),
                        self.assume(left, *and, state.clone()),
                    )
                };
                if let Some(mut right_state) = right_state {
                    let right_range = self.expression(right, &mut right_state, record);
                    let result = if stopped.is_some() {
                        left_range.join(right_range)
                    } else {
                        right_range
                    };
                    *state = merge(stopped, Some(right_state)).unwrap();
                    result
                } else {
                    *state = stopped.unwrap_or_else(|| State::unknown(state.0.len()));
                    left_range
                }
            }
            ExprKind::Conditional(test, yes, no) => {
                self.expression(test, state, record);
                let yes_state = self.assume(test, true, state.clone());
                let no_state = self.assume(test, false, state.clone());
                let yes = yes_state.map(|mut state| {
                    let value = self.expression(yes, &mut state, record);
                    (value, state)
                });
                let no = no_state.map(|mut state| {
                    let value = self.expression(no, &mut state, record);
                    (value, state)
                });
                let result = match (&yes, &no) {
                    (Some((yes, _)), Some((no, _))) => yes.join(*no),
                    (Some((value, _)), None) | (None, Some((value, _))) => *value,
                    (None, None) => Interval::UNKNOWN,
                };
                *state = merge(yes.map(|(_, state)| state), no.map(|(_, state)| state))
                    .unwrap_or_else(|| State::unknown(state.0.len()));
                result
            }
            ExprKind::Compare(values, ops) if Compare::has_identity_or_membership(ops) => {
                for value in values {
                    self.expression(value, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Compare(values, ops) => {
                self.expression(&values[0], state, record);
                let mut current = Some(state.clone());
                let mut exits = None;
                for (index, &op) in ops.iter().enumerate() {
                    let Some(mut next) = current.take() else {
                        break;
                    };
                    self.expression(&values[index + 1], &mut next, record);
                    exits = merge(
                        exits,
                        self.comparison(
                            &values[index],
                            &values[index + 1],
                            op,
                            false,
                            next.clone(),
                        ),
                    );
                    current = self.comparison(&values[index], &values[index + 1], op, true, next);
                }
                *state = merge(exits, current).unwrap_or_else(|| State::unknown(state.0.len()));
                Interval::bounded(0, 1)
            }
            ExprKind::Builtin(builtin, args) => {
                let values = args
                    .iter()
                    .map(|arg| self.expression(arg, state, record))
                    .collect::<Vec<_>>();
                match builtin {
                    Builtin::GlobalGet(slot) | Builtin::MutableGlobalGet(slot)
                        if expression.ty == Type::Int =>
                    {
                        self.globals
                            .get(*slot)
                            .copied()
                            .unwrap_or(Interval::UNKNOWN)
                    }
                    Builtin::Len => match args[0].ty {
                        Type::ListInt
                        | Type::List(_)
                        | Type::Dict(_)
                        | Type::Set(_)
                        | Type::Tuple(_) => Interval::bounded(0, MAX_LIST_LEN),
                        Type::Str | Type::Bytes => Interval {
                            min: Some(0),
                            max: None,
                        },
                        _ => Interval::UNKNOWN,
                    },
                    Builtin::IntBitCount | Builtin::IntBitLength if values[0].small().is_some() => {
                        Interval::bounded(0, 63)
                    }
                    Builtin::BytesGet => Interval::bounded(0, 255),
                    Builtin::JsonFieldIndex { .. } => Interval::bounded(-1, MAX_LIST_LEN),
                    Builtin::TryDigitSums(_) => Interval::bounded(-1, MAX_SMALL),
                    Builtin::ListGetI32(_) => {
                        Interval::bounded(i128::from(i32::MIN), i128::from(i32::MAX))
                    }
                    Builtin::IntExtremum { minimum } => values
                        .into_iter()
                        .reduce(|x, y| {
                            let select =
                                |(a, b): (i128, i128)| if *minimum { a.min(b) } else { a.max(b) };
                            Interval {
                                min: x.min.zip(y.min).map(select),
                                max: x.max.zip(y.max).map(select),
                            }
                        })
                        .unwrap_or(Interval::UNKNOWN),
                    Builtin::GetBoundedInAppendWindow { min, max, .. }
                    | Builtin::ListGetBounded { min, max, .. }
                    | Builtin::ListGetBoundedInBounds { min, max }
                    | Builtin::BoundedCursorValue { min, max }
                    | Builtin::IntBounded { min, max } => {
                        Interval::bounded(i128::from(*min), i128::from(*max))
                    }
                    Builtin::Int(_) if args[0].ty == Type::Int => values[0],
                    Builtin::Int(_) if args[0].ty == Type::Bool => Interval::bounded(0, 1),
                    _ => Interval::UNKNOWN,
                }
            }
            ExprKind::List(values) | ExprKind::Set { values, .. } | ExprKind::Tuple(values) => {
                for value in values {
                    self.expression(value, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Call(_, args) | ExprKind::Construct { args, .. } => {
                for value in &args.values {
                    self.expression(value, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Callable { receiver, .. } => {
                if let Some(receiver) = receiver {
                    self.expression(receiver, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Invoke { callable, args } => {
                self.expression(callable, state, record);
                for value in &args.values {
                    self.expression(value, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Dict(entries) => {
                for crate::ir::DictEntry { key, value } in entries {
                    if let Some(key) = key {
                        self.expression(key, state, record);
                    }
                    self.expression(value, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Field(owner, index) => {
                self.expression(owner, state, record);
                if expression.ty == Type::Int {
                    self.bounds.field_value(owner.ty, *index)
                } else {
                    Interval::UNKNOWN
                }
            }
            ExprKind::Unwrap(value) if expression.ty == Type::Int => {
                self.expression(value, state, record);
                if let ExprKind::Field(owner, index) = &value.kind {
                    self.bounds.field_value(owner.ty, *index)
                } else {
                    Interval::UNKNOWN
                }
            }
            ExprKind::Present(value)
            | ExprKind::Absent(value)
            | ExprKind::Unwrap(value)
            | ExprKind::Unary(UnaryOp::Not, value) => {
                self.expression(value, state, record);
                Interval::UNKNOWN
            }
            ExprKind::Exception { message, .. } => {
                if let Some(message) = message {
                    self.expression(message, state, record);
                }
                Interval::UNKNOWN
            }
            ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bytes(_) | ExprKind::None => {
                Interval::UNKNOWN
            }
        };
        if record && expression.ty == Type::Int {
            self.intervals
                .entry(std::ptr::from_ref(expression))
                .and_modify(|old| *old = old.join(result))
                .or_insert(result);
        }
        result
    }

    fn assume(&mut self, test: &Expr, truth: bool, state: State) -> Option<State> {
        // Refinement rereads affine locals from the post-test state. A scoped
        // operand may already have replaced or cleared an earlier local read.
        if contains_scope(test) {
            return Some(state);
        }
        match &test.kind {
            ExprKind::Bool(value) => (*value == truth).then_some(state),
            ExprKind::Unary(UnaryOp::Not, value) => self.assume(value, !truth, state),
            ExprKind::Builtin(Builtin::Bool, values) => self.assume(&values[0], truth, state),
            ExprKind::BooleanValue(and, left, right, None) => {
                if *and == truth {
                    self.assume(left, truth, state)
                        .and_then(|state| self.assume(right, truth, state))
                } else {
                    let stopped = self.assume(left, truth, state.clone());
                    let continued = self
                        .assume(left, !truth, state)
                        .and_then(|state| self.assume(right, truth, state));
                    merge(stopped, continued)
                }
            }
            ExprKind::Boolean(and, values) => {
                if *and == truth {
                    values
                        .iter()
                        .try_fold(state, |state, value| self.assume(value, truth, state))
                } else {
                    let mut alternatives = None;
                    let mut current = Some(state);
                    for value in values {
                        let Some(state) = current else { break };
                        alternatives =
                            merge(alternatives, self.assume(value, truth, state.clone()));
                        current = self.assume(value, !truth, state);
                    }
                    alternatives
                }
            }
            ExprKind::Compare(values, ops) if !Compare::has_identity_or_membership(ops) => {
                let mut alternatives = None;
                let mut current = Some(state);
                for (index, &op) in ops.iter().enumerate() {
                    let Some(state) = current else { break };
                    if !truth {
                        alternatives = merge(
                            alternatives,
                            self.comparison(
                                &values[index],
                                &values[index + 1],
                                op,
                                false,
                                state.clone(),
                            ),
                        );
                    }
                    current = self.comparison(&values[index], &values[index + 1], op, true, state);
                }
                if truth { current } else { alternatives }
            }
            _ => Some(state),
        }
    }

    /// Only affine expressions of immutable integer locals can refine storage.
    /// Heap reads and lengths may supply universal bounds, but are never treated
    /// as repeated reads of the same value across user calls or alias mutation.
    fn comparison(
        &mut self,
        left: &Expr,
        right: &Expr,
        op: CmpOp,
        truth: bool,
        state: State,
    ) -> Option<State> {
        if left.ty != Type::Int
            || right.ty != Type::Int
            || contains_scope(left)
            || contains_scope(right)
        {
            return Some(state);
        }
        let Some(op) = Compare::from_operator(op) else {
            return Some(state);
        };
        let op = if truth {
            op
        } else {
            match op {
                Compare::Equal => Compare::NotEqual,
                Compare::NotEqual => Compare::Equal,
                Compare::Less => Compare::GreaterEqual,
                Compare::LessEqual => Compare::Greater,
                Compare::Greater => Compare::LessEqual,
                Compare::GreaterEqual => Compare::Less,
            }
        };
        let (left, right, op) = match op {
            Compare::Greater => (right, left, Compare::Less),
            Compare::GreaterEqual => (right, left, Compare::LessEqual),
            _ => (left, right, op),
        };
        let a = self.expression(left, &mut state.clone(), false);
        let b = self.expression(right, &mut state.clone(), false);
        match op {
            Compare::Less | Compare::LessEqual => {
                let strict = i128::from(matches!(op, Compare::Less));
                let left_bound = Interval {
                    min: None,
                    max: b.max.and_then(|value| value.checked_sub(strict)),
                };
                let right_bound = Interval {
                    min: a.min.and_then(|value| value.checked_add(strict)),
                    max: None,
                };
                a.intersect(left_bound)?;
                b.intersect(right_bound)?;
                let state = refine(left, left_bound, state)?;
                refine(right, right_bound, state)
            }
            Compare::Equal => {
                let common = a.intersect(b)?;
                let state = refine(left, common, state)?;
                refine(right, common, state)
            }
            Compare::NotEqual => {
                if a.singleton()
                    .zip(b.singleton())
                    .is_some_and(|(a, b)| a == b)
                {
                    return None;
                }
                let state = exclude(left, a, b.singleton(), state)?;
                exclude(right, b, a.singleton(), state)
            }
            Compare::Greater | Compare::GreaterEqual => unreachable!(),
        }
    }
}

/// Guard refinement must not replay a value after one of its scoped operands
/// has changed local storage. Ordinary guards keep their existing affine proofs.
fn contains_scope(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Scope { .. } | ExprKind::Bind(..) => true,
        ExprKind::List(values)
        | ExprKind::Set { values, .. }
        | ExprKind::Tuple(values)
        | ExprKind::Compare(values, _)
        | ExprKind::Boolean(_, values)
        | ExprKind::Builtin(_, values) => values.iter().any(contains_scope),
        ExprKind::Call(_, args) | ExprKind::Construct { args, .. } => {
            args.values.iter().any(contains_scope)
        }
        ExprKind::Callable { receiver, .. } => receiver.as_deref().is_some_and(contains_scope),
        ExprKind::Invoke { callable, args } => {
            contains_scope(callable) || args.values.iter().any(contains_scope)
        }
        ExprKind::Dict(entries) => entries.iter().any(|entry| {
            entry.key.as_ref().is_some_and(contains_scope) || contains_scope(&entry.value)
        }),
        ExprKind::Present(value)
        | ExprKind::Absent(value)
        | ExprKind::Unwrap(value)
        | ExprKind::Unary(_, value)
        | ExprKind::Field(value, _) => contains_scope(value),
        ExprKind::BooleanValue(_, left, right, predicate) => {
            predicate.is_some() || contains_scope(left) || contains_scope(right)
        }
        ExprKind::Binary(_, left, right, ..) => contains_scope(left) || contains_scope(right),
        ExprKind::Conditional(test, yes, no) => {
            contains_scope(test) || contains_scope(yes) || contains_scope(no)
        }
        ExprKind::Exception { message, .. } => message.as_deref().is_some_and(contains_scope),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Bytes(_)
        | ExprKind::None
        | ExprKind::Local(_) => false,
    }
}

/// Bounds all yielded values, independently of reassignment of the visible loop
/// target. Unknown step signs retain the general path; zero-step failure occurs
/// in the existing runtime lowering before the body can run.
fn range_values(args: &[Interval]) -> Option<Interval> {
    let (start, stop, step) = range_arguments(args);
    let result = if step.min.is_some_and(|value| value > 0) {
        Interval {
            min: start.min,
            max: stop.max.and_then(|value| value.checked_sub(1)),
        }
    } else if step.max.is_some_and(|value| value < 0) {
        Interval {
            min: stop.min.and_then(|value| value.checked_add(1)),
            max: start.max,
        }
    } else {
        Interval::UNKNOWN
    };
    Interval::UNKNOWN.intersect(result)
}

fn range_arguments(args: &[Interval]) -> (Interval, Interval, Interval) {
    match args {
        [stop] => (Interval::exact(0), *stop, Interval::exact(1)),
        [start, stop] => (*start, *stop, Interval::exact(1)),
        [start, stop, step] => (*start, *stop, *step),
        _ => unreachable!("range arity was checked"),
    }
}

/// The last yielded cursor is strictly below/above stop, but its increment can
/// exceed the small range. Include that increment before allowing native loop
/// control; the visible target's interval alone is insufficient.
fn cursor_values(args: &[Interval]) -> Option<Interval> {
    let (start, stop, step) = range_arguments(args);
    let start = start.small()?;
    let stop = stop.small()?;
    let step = step.small()?;
    let result = if step.min > 0 {
        Interval::bounded(
            i128::from(start.min),
            i128::from(start.max).max(i128::from(stop.max) - 1 + i128::from(step.max)),
        )
    } else if step.max < 0 {
        Interval::bounded(
            i128::from(start.min).min(i128::from(stop.min) + 1 + i128::from(step.min)),
            i128::from(start.max),
        )
    } else {
        return None;
    };
    result.small()?;
    Some(result)
}

#[derive(Clone, Copy)]
struct Affine {
    slot: Option<usize>,
    scale: i128,
    offset: i128,
}

impl Affine {
    fn local(slot: usize) -> Self {
        Self {
            slot: Some(slot),
            scale: 1,
            offset: 0,
        }
    }
}

/// Recognizes one-local affine forms without re-reading any heap expression.
/// Checked coefficients and offsets make unusually large literals conservative.
fn affine(expression: &Expr) -> Option<Affine> {
    affine_with(expression, &|leaf| match leaf.kind {
        ExprKind::Local(slot) => Some(Affine::local(slot)),
        _ => None,
    })
}

fn affine_with(expression: &Expr, resolve: &impl Fn(&Expr) -> Option<Affine>) -> Option<Affine> {
    if expression.ty != Type::Int {
        return None;
    }
    match &expression.kind {
        ExprKind::Int(value) => Some(Affine {
            slot: None,
            scale: 0,
            offset: value.parse().ok()?,
        }),
        ExprKind::Unary(UnaryOp::USub, value) => {
            let value = affine_with(value, resolve)?;
            Some(Affine {
                slot: value.slot,
                scale: value.scale.checked_neg()?,
                offset: value.offset.checked_neg()?,
            })
        }
        ExprKind::Binary(op, left, right, ..) => {
            let left = affine_with(left, resolve)?;
            let right = affine_with(right, resolve)?;
            match op {
                Binary::Add | Binary::Subtract => {
                    if left.slot.is_some() && right.slot.is_some() && left.slot != right.slot {
                        return None;
                    }
                    let sign = if matches!(op, Binary::Add) { 1 } else { -1 };
                    Some(Affine {
                        slot: left.slot.or(right.slot),
                        scale: left.scale.checked_add(right.scale.checked_mul(sign)?)?,
                        offset: left.offset.checked_add(right.offset.checked_mul(sign)?)?,
                    })
                }
                Binary::Multiply => {
                    let (value, factor) = if right.scale == 0 {
                        (left, right.offset)
                    } else if left.scale == 0 {
                        (right, left.offset)
                    } else {
                        return None;
                    };
                    Some(Affine {
                        slot: value.slot,
                        scale: value.scale.checked_mul(factor)?,
                        offset: value.offset.checked_mul(factor)?,
                    })
                }
                _ => None,
            }
        }
        _ => resolve(expression),
    }
}

/// Express each assigned integer in terms of iteration-entry slots. A single
/// direct helper can project its argument, without inspecting another call.
fn assigned_form(
    expr: &Expr,
    slots: &HashMap<usize, Affine>,
    functions: &[Function],
) -> Option<Affine> {
    affine_with(expr, &|leaf| match &leaf.kind {
        ExprKind::Local(slot) => Some(
            slots
                .get(slot)
                .copied()
                .unwrap_or_else(|| Affine::local(*slot)),
        ),
        ExprKind::Call(id, args) => {
            let f = &functions[*id];
            let ([arg], [param], [Statement::Return(result)]) = (
                args.values.as_slice(),
                f.params.as_slice(),
                f.body.as_slice(),
            ) else {
                return None;
            };
            let arg = assigned_form(arg, slots, functions)?;
            affine_with(result, &|leaf| {
                matches!(leaf.kind, ExprKind::Local(slot) if slot == *param).then_some(arg)
            })
        }
        _ => None,
    })
}

/// Find a stable dictionary root receiving one distinct key per iteration.
/// Only integer assignments may precede the store. They cannot rebind the
/// table or run callbacks. A nonzero affine scale preserves distinctness even
/// beyond the immediate integer range, since Python arithmetic is exact.
pub(crate) fn distinct_range_keys(
    body: &[Statement],
    index: usize,
    functions: &[Function],
) -> Option<usize> {
    let (Statement::SetItem(_, table, key, value), prefix) = body.split_last()? else {
        return None;
    };
    let ExprKind::Local(table_slot) = table.kind else {
        return None;
    };
    if !matches!(table.ty, Type::Dict(_)) {
        return None;
    }
    let mut slots = HashMap::new();
    for statement in prefix {
        let Statement::Assign(slot, expr) = statement else {
            return None;
        };
        let form = assigned_form(expr, &slots, functions)?;
        slots.insert(*slot, form);
    }
    if !matches!(value.kind, ExprKind::Local(_) | ExprKind::Int(_)) {
        assigned_form(value, &slots, functions)?;
    }
    let form = assigned_form(key, &slots, functions)?;
    (form.slot == Some(index) && form.scale != 0).then_some(table_slot)
}

/// A counted while has the same trip count as a range if its limit and
/// cursor are untouched before the final constant increment.
pub(crate) fn counted_while_keys<'a>(
    test: &'a Expr,
    body: &[Statement],
    functions: &[Function],
) -> Option<(usize, usize, &'a Expr, i64)> {
    let ExprKind::Compare(values, ops) = &test.kind else {
        return None;
    };
    let ([lhs, rhs], [op]) = (values.as_slice(), ops.as_slice()) else {
        return None;
    };
    let (Statement::Assign(index, next), stores) = body.split_last()? else {
        return None;
    };
    let form = affine(next)?;
    let step = form.offset;
    let (cursor, bound) = match (op, step.signum()) {
        (CmpOp::Lt, 1) | (CmpOp::Gt, -1) => (lhs, rhs),
        (CmpOp::Gt, 1) | (CmpOp::Lt, -1) => (rhs, lhs),
        _ => return None,
    };
    let stop = match bound.kind {
        ExprKind::Local(k) if bound.ty == Type::Int && k != *index => Some(k),
        _ if bound.tagged_integer_literal().is_some() => None,
        _ => return None,
    };
    if !matches!(cursor.kind, ExprKind::Local(k) if k == *index)
        || form.slot != Some(*index)
        || form.scale != 1
        || !(MIN_SMALL..=MAX_SMALL).contains(&step)
        || stores
            .iter()
            .any(|s| matches!(s, Statement::Assign(k, _) if k == index || Some(*k) == stop))
    {
        return None;
    }
    let table = distinct_range_keys(stores, *index, functions)?;
    Some((table, *index, bound, step as i64))
}

fn refine(expression: &Expr, bounds: Interval, mut state: State) -> Option<State> {
    let Some(form) = affine(expression) else {
        return Some(state);
    };
    if form.scale == 0 {
        Interval::exact(form.offset).intersect(bounds)?;
        return Some(state);
    }
    let slot = form.slot?;
    let lower = bounds.min.and_then(|value| value.checked_sub(form.offset));
    let upper = bounds.max.and_then(|value| value.checked_sub(form.offset));
    let (lower, upper) = if form.scale > 0 {
        (lower, upper)
    } else {
        (upper, lower)
    };
    let bounds = Interval {
        min: lower.and_then(|value| divide(value, form.scale, true)),
        max: upper.and_then(|value| divide(value, form.scale, false)),
    };
    state.0[slot] = state.0[slot].intersect(bounds)?;
    Some(state)
}

/// Intervals can exclude an endpoint, but not a hole in their interior.
fn exclude(
    expression: &Expr,
    interval: Interval,
    value: Option<i128>,
    state: State,
) -> Option<State> {
    let Some(value) = value else {
        return Some(state);
    };
    let bounds = Interval {
        min: if interval.min == Some(value) {
            value.checked_add(1)
        } else {
            None
        },
        max: if interval.max == Some(value) {
            value.checked_sub(1)
        } else {
            None
        },
    };
    refine(expression, bounds, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(source: &str) -> Module {
        crate::frontend::lower(&crate::modules::SourceGraph::single(source).unwrap()).unwrap()
    }

    fn expressions(function: &Function) -> Vec<&Expr> {
        let mut output = Vec::new();
        crate::ir::walk_expressions(&function.body, &mut |expression| output.push(expression));
        output
    }

    #[test]
    fn recover_only_mathematically_exact_wrapped_operations() {
        use crate::ir::WrappingOp::{Add, Multiply, Subtract};
        for (a, op, b, exact) in [
            (i64::MAX, Add, 1, false),
            (i64::MIN, Subtract, 1, false),
            (i64::MIN, Multiply, -1, false),
            (i64::MAX, Multiply, 1, true),
            (i64::MAX, Add, -1, true),
            (i64::MIN, Subtract, -1, true),
        ] {
            let mut program = module("pass\n");
            let operation = Binary::Wrap64(op);
            let mut value = Expr::integer(0);
            value.kind = ExprKind::Binary(
                operation,
                Box::new(Expr::integer(a)),
                Box::new(Expr::integer(b)),
                None,
            );
            program.entry.body = vec![Statement::Expr(value)];
            simplify_wraps(&mut program);
            let Statement::Expr(Expr {
                kind: ExprKind::Binary(result, ..),
                ..
            }) = &program.entry.body[0]
            else {
                panic!()
            };
            assert_eq!(*result == op.exact(), exact);
        }
        // A merge that straddles the sign boundary must lose its lower
        // bound. There is no evidence for skipping the wrap in the loop.
        let interval = Interval::bounded(0, i128::from(i64::MAX));
        let result = interval.binary(Binary::Wrap64(Add), Interval::exact(1));
        assert_eq!(
            result,
            Interval::bounded(i128::from(i64::MIN), i128::from(i64::MAX))
        );
    }

    #[test]
    fn native_inputs_follow_formal_order_and_all_record_writers() {
        use crate::ir::CallArgs;
        let mut program = module("print(0)\n");
        let class = Type::Class(0);
        let owner = || Expr::local(0, class);
        let field = |index| Expr {
            ty: Type::Int,
            kind: ExprKind::Field(Box::new(owner()), index),
        };
        program.class_fields = vec![vec![Type::Int; 2]];
        program.functions = vec![Function {
            params: vec![0, 1],
            returns: Type::None,
            locals: vec![class, Type::Int],
            body: vec![Statement::SetField(owner(), 1, Expr::local(1, Type::Int))],
        }];
        let mut args = CallArgs::positional(vec![field(0), owner()]);
        args.order = vec![1, 0];
        program.entry.locals = vec![class];
        program.entry.body = vec![
            Statement::SetField(owner(), 0, Expr::integer(5)),
            Statement::Expr(Expr {
                ty: Type::None,
                kind: ExprKind::Call(0, args),
            }),
            Statement::Expr(field(1)),
        ];
        let read = |program: &Module| {
            let Statement::Expr(value) = &program.entry.body[2] else {
                panic!()
            };
            assert_eq!(analyze(program).integer(value), None);
            analyze_native(program).integer(value)
        };
        assert_eq!(read(&program), Some(IntRange { min: 0, max: 5 }));
        // A copy cycle through a helper and a temporary cannot invent
        // integers. A second seed contributes both of its endpoints.
        program.entry.locals.push(Type::Int);
        program.entry.body.extend([
            Statement::Assign(1, field(1)),
            Statement::SetField(owner(), 0, Expr::local(1, Type::Int)),
            Statement::SetField(owner(), 1, Expr::integer(-7)),
        ]);
        assert_eq!(read(&program), Some(IntRange { min: -7, max: 5 }));
        // An unseeded upstream component poisons even a seeded user.
        program.class_fields[0].extend([Type::Int; 2]);
        program.entry.body.extend([
            Statement::SetField(owner(), 2, field(3)),
            Statement::SetField(owner(), 3, field(2)),
            Statement::SetField(owner(), 1, field(2)),
        ]);
        assert_eq!(read(&program), None);
        program.entry.body.truncate(6);
        for stmt in [
            Statement::SetField(owner(), 0, Expr::integer(1_u128 << 100)),
            Statement::AugmentField(owner(), 1, Binary::Add, Expr::integer(1)),
            Statement::Expr(Expr {
                ty: Type::Callable(0),
                kind: ExprKind::Callable {
                    function: 0,
                    receiver: None,
                },
            }),
            Statement::Expr(Expr {
                ty: class,
                kind: ExprKind::Builtin(Builtin::RecordView, vec![owner()]),
            }),
        ] {
            program.entry.body.push(stmt);
            assert_eq!(read(&program), None);
            program.entry.body.pop();
        }
        program.functions[0]
            .body
            .insert(0, Statement::Assign(1, Expr::integer(1_u128 << 90)));
        assert_eq!(read(&program), None);
        program.functions[0].body.remove(0);
        program.class_fields.push(vec![Type::Int; 2]);
        program.types.add_concrete_subclass(1, &[0]);
        assert_eq!(read(&program), None);
    }

    #[test]
    fn native_optional_field_proves_only_the_unwrapped_payload() {
        let mut program = module("print(0)\n");
        let class = Type::Class(0);
        let ty = program.types.optional(Type::Int);
        let owner = || Expr::local(0, class);
        program.class_fields = vec![vec![ty]];
        program.entry.locals = vec![class];
        program.entry.body = vec![
            Statement::SetField(
                owner(),
                0,
                Expr {
                    ty,
                    kind: ExprKind::Present(Box::new(Expr::integer(7))),
                },
            ),
            Statement::Expr(Expr {
                ty: Type::Int,
                kind: ExprKind::Unwrap(Box::new(Expr {
                    ty,
                    kind: ExprKind::Field(Box::new(owner()), 0),
                })),
            }),
        ];
        let Statement::Expr(value) = &program.entry.body[1] else {
            panic!()
        };
        let ExprKind::Unwrap(field) = &value.kind else {
            panic!()
        };
        let facts = analyze_native(&program);
        assert_eq!(facts.integer(value), Some(IntRange { min: 0, max: 7 }));
        assert_eq!(facts.integer(field), None);
    }

    #[test]
    fn global_literal_ranges_include_teardown_and_all_writers() {
        for (store, expected) in [
            ("flag = 12", Some(IntRange { min: 0, max: 12 })),
            ("flag = 4611686018427387904", None),
            ("flag = x", None),
            ("flag += 1", None),
        ] {
            let source = format!(
                "flag = 5\n\ndef change(x: int) -> None:\n    global flag\n    if x:\n        {store}\n\ndef read() -> int:\n    return flag\n\nchange(1)\nprint(read())\n"
            );
            let module = module(&source);
            let facts = analyze(&module);
            let isolated = analyze_functions(module.functions.iter());
            let mut seen = false;
            for function in &module.functions {
                for value in expressions(function) {
                    if matches!(
                        value.kind,
                        ExprKind::Builtin(Builtin::GlobalGet(_) | Builtin::MutableGlobalGet(_), _)
                    ) && value.ty == Type::Int
                    {
                        assert_eq!(facts.integer(value), expected, "{store}");
                        assert_eq!(isolated.integer(value), None);
                        seen = true;
                    }
                }
            }
            assert!(seen, "{store}");
        }
    }

    #[test]
    fn boolean_values_preserve_nested_guard_ranges() {
        for expression in [
            "(0 <= index and index < 4) and values[index] == 7",
            "(index < 0 or index >= 4) or values[index] == 7",
        ] {
            let module = module(&format!(
                "def guarded(values: list[int], index: int) -> bool:\n    return {expression}\n"
            ));
            let facts = analyze(&module);
            let access = expressions(&module.functions[0])
                .into_iter()
                .find_map(|expression| match &expression.kind {
                    ExprKind::Builtin(Builtin::ListGet(_), args) => Some(&args[1]),
                    _ => None,
                })
                .unwrap();
            assert_eq!(facts.integer(access), Some(IntRange { min: 0, max: 3 }));
        }
    }

    #[test]
    fn scoped_expansion_preserves_index_range_proofs() {
        let module = module(
            "def copied_value(values: list[int], index: int) -> int:\n    copied = [*values, *range(3)]\n    if 0 <= index < len(copied):\n        return copied[index]\n    return -1\n",
        );
        let facts = analyze(&module);
        let values = expressions(&module.functions[0]);
        assert_eq!(
            values
                .iter()
                .filter(|value| value.spread_operand().is_some())
                .count(),
            1
        );
        let mut indices = values.into_iter().filter_map(|value| match &value.kind {
            ExprKind::Builtin(Builtin::ListGet(_), args) => Some(&args[1]),
            _ => None,
        });
        assert_eq!(
            facts.integer(indices.next().unwrap()),
            Some(IntRange {
                min: 0,
                max: MAX_LIST_LEN as i64 - 1,
            })
        );
        assert!(indices.next().is_none());
    }

    #[test]
    fn scoped_integer_owners_include_moves_and_cleanup() {
        for (value, small) in [
            (ExprKind::Int("7".into()), true),
            (
                ExprKind::Int("1000000000000000000000000000000".into()),
                false,
            ),
            (ExprKind::Local(0), false),
        ] {
            let mut module = module("def owners(unknown: int) -> None:\n    pass\n");
            let function = &mut module.functions[0];
            function.locals = vec![Type::Int; 4];
            function.body = vec![
                Statement::Assign(
                    3,
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Scope {
                            body: vec![
                                Statement::Assign(
                                    1,
                                    Expr {
                                        ty: Type::Int,
                                        kind: value,
                                    },
                                ),
                                Statement::Move(2, 1),
                            ],
                            value: Box::new(Expr::local(2, Type::Int)),
                            clear: vec![1, 2],
                        },
                    },
                ),
                Statement::Expr(Expr::local(2, Type::Int)),
            ];
            let facts = analyze(&module);
            let function = &module.functions[0];
            let Statement::Assign(_, result) = &function.body[0] else {
                unreachable!()
            };
            assert_eq!(
                facts.integer(result),
                small.then_some(IntRange { min: 7, max: 7 })
            );
            let Statement::Expr(cleared) = &function.body[1] else {
                unreachable!()
            };
            assert_eq!(facts.integer(cleared), Some(IntRange { min: 0, max: 0 }));
            assert_eq!(facts.small_locals(function), [false, small, small, small]);
        }
    }

    #[test]
    fn moved_and_cleared_slots_reset_only_exact_integers() {
        let mut module =
            module("def owners(value: int, optional: int | None) -> None:\n    pass\n");
        let function = &mut module.functions[0];
        let optional = function.locals[1];
        function.locals.extend([Type::Int, optional]);
        let local = |slot, ty| Statement::Expr(Expr::local(slot, ty));
        function.body = vec![
            Statement::Move(2, 0),
            Statement::Move(3, 1),
            local(0, Type::Int),
            local(1, optional),
            local(2, Type::Int),
            local(3, optional),
            Statement::Clear(2),
            Statement::Clear(3),
            local(2, Type::Int),
            local(3, optional),
        ];
        let facts = analyze(&module);
        let function = &module.functions[0];
        let ranges = expressions(function)
            .into_iter()
            .map(|value| facts.integer(value))
            .collect::<Vec<_>>();
        let zero = Some(IntRange { min: 0, max: 0 });
        assert_eq!(ranges, [zero, None, None, None, zero, None]);
        assert_eq!(facts.small_locals(function), [false; 4]);
    }

    #[test]
    fn suspended_pipeline_cleanup_preserves_nonnegative_list_cursors() {
        for (source, condition) in [
            ("values", "left == right"),
            ("reversed(values)", "left == right"),
            (
                "values",
                "left == right and sys._getframemodulename(0) == '__main__'",
            ),
        ] {
            let module = module(&format!(
                "import sys\ndef same(values: list[int]) -> bool:\n    return all({condition} for left, right in zip({source}, {source}))\n"
            ));
            let facts = analyze(&module);
            let mut accesses = 0;
            for value in expressions(&module.functions[0]) {
                if let ExprKind::Builtin(Builtin::ListGet(_), args) = &value.kind {
                    accesses += 1;
                    assert_eq!(
                        facts.integer(&args[1]),
                        Some(IntRange {
                            min: 0,
                            max: MAX_LIST_LEN as i64 - 1,
                        }),
                        "{source}, {condition}"
                    );
                }
            }
            assert!(accesses >= 2, "both zip inputs must be checked");
        }
    }

    #[test]
    fn scoped_cleanup_restores_integers_on_every_loop_exit() {
        for exit in [
            None,
            Some(Statement::Break),
            Some(Statement::Continue),
            Some(Statement::Exhaust),
        ] {
            let mut module = module("def scoped(again: bool) -> int:\n    return 0\n");
            let function = &mut module.functions[0];
            function.locals.push(Type::Int);
            let mut body = vec![Statement::Assign(
                1,
                Expr::integer("1000000000000000000000000000000"),
            )];
            body.extend(exit);
            function.body = vec![
                Statement::Assign(1, Expr::integer(2)),
                Statement::While(
                    Expr::local(0, Type::Bool),
                    vec![Statement::Scope {
                        body,
                        clear: vec![1],
                    }],
                    Vec::new(),
                ),
                Statement::Return(Expr::local(1, Type::Int)),
            ];
            let facts = analyze(&module);
            let function = &module.functions[0];
            let Statement::Return(value) = &function.body[2] else {
                unreachable!()
            };
            assert_eq!(facts.integer(value), Some(IntRange { min: 0, max: 2 }));
            assert!(!facts.small_locals(function)[1]);
        }
    }

    #[test]
    fn scoped_branch_writes_join_every_normal_successor() {
        for kind in 0..3 {
            let mut module = module("def branch(flag: bool) -> int:\n    return 0\n");
            let function = &mut module.functions[0];
            function.locals.push(Type::Int);
            let flag = Expr::local(0, Type::Bool);
            let write = Expr {
                ty: Type::Bool,
                kind: ExprKind::Scope {
                    body: vec![Statement::Assign(
                        1,
                        Expr::integer("1000000000000000000000000000000"),
                    )],
                    value: Box::new(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Bool(true),
                    }),
                    clear: Vec::new(),
                },
            };
            let expression = match kind {
                0 => ExprKind::Conditional(
                    Box::new(flag),
                    Box::new(write),
                    Box::new(Expr {
                        ty: Type::Bool,
                        kind: ExprKind::Bool(false),
                    }),
                ),
                1 => ExprKind::Boolean(true, vec![flag, write]),
                _ => ExprKind::BooleanValue(false, Box::new(flag), Box::new(write), None),
            };
            function.body = vec![
                Statement::Assign(1, Expr::integer(0)),
                Statement::Expr(Expr {
                    ty: Type::Bool,
                    kind: expression,
                }),
                Statement::Return(Expr::local(1, Type::Int)),
            ];
            let facts = analyze(&module);
            let function = &module.functions[0];
            let Statement::Return(value) = &function.body[2] else {
                unreachable!()
            };
            assert_eq!(facts.integer(value), None);
            assert!(!facts.small_locals(function)[1]);
        }
    }

    #[test]
    fn scoped_comparison_keeps_the_earlier_operand_snapshot() {
        let mut module = module("def compared() -> int:\n    return 0\n");
        let function = &mut module.functions[0];
        function.locals = vec![Type::Int; 2];
        let huge = Expr::integer("1000000000000000000000000000000");
        let test = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(
                vec![
                    Expr::local(0, Type::Int),
                    Expr {
                        ty: Type::Int,
                        kind: ExprKind::Scope {
                            body: vec![Statement::Assign(0, huge.clone())],
                            value: Box::new(Expr::integer(2)),
                            clear: Vec::new(),
                        },
                    },
                ],
                vec![CmpOp::Lt],
            ),
        };
        function.body = vec![
            Statement::Assign(0, Expr::integer(1)),
            Statement::Assign(1, Expr::integer(0)),
            // The actual comparison is 1 < 2. Rereading slot 0 after the RHS
            // would incorrectly discard this branch and prove the result zero.
            Statement::If(test, vec![Statement::Assign(1, huge)], Vec::new()),
            Statement::Return(Expr::local(1, Type::Int)),
        ];
        let facts = analyze(&module);
        let function = &module.functions[0];
        let Statement::Return(value) = &function.body[3] else {
            unreachable!()
        };
        assert_eq!(facts.integer(value), None);
    }

    #[test]
    fn scoped_while_tests_participate_in_the_fixed_point() {
        let mut module = module("def growing(again: bool) -> int:\n    return 0\n");
        let function = &mut module.functions[0];
        function.locals.push(Type::Int);
        function.body = vec![
            Statement::Assign(1, Expr::integer(1)),
            Statement::While(
                Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Scope {
                        body: vec![Statement::Assign(
                            1,
                            Expr {
                                ty: Type::Int,
                                kind: ExprKind::Binary(
                                    Binary::Multiply,
                                    Box::new(Expr::local(1, Type::Int)),
                                    Box::new(Expr::integer(2)),
                                    None,
                                ),
                            },
                        )],
                        value: Box::new(Expr::local(0, Type::Bool)),
                        clear: Vec::new(),
                    },
                },
                Vec::new(),
                Vec::new(),
            ),
            Statement::Return(Expr::local(1, Type::Int)),
        ];
        let facts = analyze(&module);
        let function = &module.functions[0];
        let Statement::Return(value) = &function.body[2] else {
            unreachable!()
        };
        assert_eq!(facts.integer(value), None);
        assert!(!facts.small_locals(function)[1]);
    }

    #[test]
    fn conditional_results_join_only_the_selected_branch_ranges() {
        let module =
            module("def bounded(value: int) -> int:\n    return value if 0 <= value < 8 else 0\n");
        let facts = analyze(&module);
        let expression = expressions(&module.functions[0])
            .into_iter()
            .find(|expression| matches!(expression.kind, ExprKind::Conditional(..)))
            .unwrap();
        assert_eq!(facts.integer(expression), Some(IntRange { min: 0, max: 7 }));
        let ExprKind::Conditional(_, yes, _) = &expression.kind else {
            unreachable!();
        };
        assert_eq!(facts.integer(yes), Some(IntRange { min: 0, max: 7 }));
    }

    #[test]
    fn conditional_unknown_arm_prevents_small_integer_proof() {
        let module =
            module("def choose(flag: bool, value: int) -> int:\n    return 0 if flag else value\n");
        let facts = analyze(&module);
        let expression = expressions(&module.functions[0])
            .into_iter()
            .find(|expression| matches!(expression.kind, ExprKind::Conditional(..)))
            .unwrap();
        assert_eq!(facts.integer(expression), None);
    }

    #[test]
    fn heap_indices_and_arithmetic_survive_loop_widening() {
        let module = module(
            r#"
def pop_ready(ready: list[int]) -> int:
    result = ready[0]
    last = ready.pop()
    count = len(ready)
    if count > 0:
        position = 0
        while position * 2 + 1 < count:
            child = position * 2 + 1
            if child + 1 < count and ready[child + 1] < ready[child]:
                child += 1
            if ready[child] >= last:
                break
            ready[position] = ready[child]
            position = child
        ready[position] = last
    return result
"#,
        );
        let facts = analyze(&module);
        let mut accesses = 0;
        let mut arithmetic = 0;
        for expression in expressions(&module.functions[0]) {
            match &expression.kind {
                ExprKind::Builtin(Builtin::ListGet(_), args) => {
                    accesses += 1;
                    assert!(facts.integer(&args[1]).is_some_and(|range| range.min >= 0));
                    assert_eq!(
                        facts.integer(expression),
                        None,
                        "a bounded index does not bound its element"
                    );
                }
                ExprKind::Binary(..) => {
                    arithmetic += 1;
                    assert!(facts.integer(expression).is_some());
                }
                _ => {}
            }
        }
        assert_eq!(accesses, 5);
        assert!(arithmetic >= 7);
        // Heap elements remain arbitrary precision, while the count and both
        // loop indices have no possible owning BigInt value, even on cleanup.
        let function = &module.functions[0];
        let integers: Vec<_> = function
            .locals
            .iter()
            .zip(facts.small_locals(function))
            .filter_map(|(&ty, small)| (ty == Type::Int).then_some(small))
            .collect();
        assert_eq!(integers, [false, false, true, true, true]);
    }

    #[test]
    fn guards_refine_successors_but_not_prior_operands() {
        let module = module(
            r#"
def guarded(value: int, values: list[int]) -> int:
    if 0 <= value and value < len(values):
        return values[value]
    return -1

def rejected(value: int, values: list[int]) -> int:
    if value < 0 or value >= len(values):
        return -1
    return values[value]

def chained(value: int, values: list[int]) -> int:
    if 0 <= value < len(values):
        return values[value]
    return -1
"#,
        );
        let facts = analyze(&module);
        for function in &module.functions {
            let mut accesses = 0;
            for expression in expressions(function) {
                match &expression.kind {
                    ExprKind::Builtin(Builtin::ListGet(_), args) => {
                        accesses += 1;
                        assert_eq!(
                            facts.integer(&args[1]),
                            Some(IntRange {
                                min: 0,
                                max: MAX_LIST_LEN as i64 - 1
                            })
                        );
                    }
                    ExprKind::Compare(values, _) => {
                        for value in values {
                            if matches!(value.kind, ExprKind::Local(_)) {
                                assert_eq!(
                                    facts.integer(value),
                                    None,
                                    "a guard cannot prove its own earlier load small"
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            assert_eq!(accesses, 1);
        }
    }

    #[test]
    fn loop_growth_breaks_and_continues_invalidate_small_facts() {
        let module = module(
            r#"
def growing(again: bool) -> int:
    value = 1
    while again:
        value *= 2
    return value

def breaking(again: bool, huge: int) -> int:
    value = 0
    while again:
        if again:
            value = huge
            break
        value += 1
    return value

def continuing(again: bool, huge: int) -> int:
    value = 0
    while again:
        if again:
            value = huge
            continue
        value = 0
    return value
"#,
        );
        let facts = analyze(&module);
        for function in &module.functions {
            let Some(Statement::Return(value)) = function.body.last() else {
                panic!("expected return")
            };
            assert_eq!(facts.integer(value), None);
            assert!(facts.small_locals(function).into_iter().all(|small| !small));
        }
        let multiply = expressions(&module.functions[0])
            .into_iter()
            .find(|expression| matches!(expression.kind, ExprKind::Binary(Binary::Multiply, ..)))
            .unwrap();
        assert_eq!(facts.integer(multiply), None);
    }

    #[test]
    fn range_targets_reset_but_rebound_exit_values_remain_unknown() {
        let module = module(
            r#"
def target(values: list[int], huge: int) -> int:
    value = 0
    for value in range(len(values)):
        print(value)
        value = huge
    return value

def descending(values: list[int]) -> None:
    for value in range(len(values) - 1, -1, -1):
        print(value)
"#,
        );
        let facts = analyze(&module);
        for function in &module.functions {
            for expression in expressions(function) {
                if let ExprKind::Builtin(Builtin::Print, args) = &expression.kind {
                    assert_eq!(
                        facts.integer(&args[0]),
                        Some(IntRange {
                            min: 0,
                            max: MAX_LIST_LEN as i64 - 1
                        })
                    );
                }
            }
        }
        let Some(Statement::Return(value)) = module.functions[0].body.last() else {
            panic!("expected return")
        };
        assert_eq!(facts.integer(value), None);
        let function = &module.functions[0];
        let small = facts.small_locals(function);
        let Statement::Scope { body, .. } = &function.body[1] else {
            panic!("expected range scope")
        };
        let Statement::For {
            target,
            cursor,
            stop,
            step,
            ..
        } = &body[0]
        else {
            panic!("expected range loop")
        };
        assert!(!small[*target], "the body can leave a BigInt target owner");
        assert!([cursor, stop, step].into_iter().all(|slot| small[*slot]));
    }

    #[test]
    fn range_control_proofs_include_final_increment() {
        let module = module(
            r#"
def controls(values: list[int], step: int) -> None:
    for value in range(len(values)):
        print(value)
    for value in range(len(values) - 1, -1, -1):
        print(value)
    for value in range(4611686018427387902, 4611686018427387903, 2):
        print(value)
    for value in range(-4611686018427387903, -4611686018427387904, -2):
        print(value)
    for value in range(0, 1, step):
        print(value)
"#,
        );
        let facts = analyze(&module);
        let loops = module.functions[0]
            .body
            .iter()
            .flat_map(|statement| {
                if let Statement::Scope { body, .. } = statement {
                    body.as_slice()
                } else {
                    std::slice::from_ref(statement)
                }
            })
            .filter(|statement| matches!(statement, Statement::For { .. }))
            .collect::<Vec<_>>();
        assert_eq!(loops.len(), 5);
        assert_eq!(
            facts.range_cursor(loops[0]),
            Some(IntRange {
                min: 0,
                max: MAX_LIST_LEN as i64
            })
        );
        assert_eq!(
            facts.range_cursor(loops[1]),
            Some(IntRange {
                min: -1,
                max: MAX_LIST_LEN as i64 - 1
            })
        );
        for statement in &loops[2..] {
            assert_eq!(facts.range_cursor(statement), None);
        }
        let small = facts.small_locals(&module.functions[0]);
        for (index, statement) in loops.into_iter().enumerate() {
            let Statement::For {
                target,
                cursor,
                stop,
                step,
                ..
            } = statement
            else {
                unreachable!()
            };
            assert!(!small[*target], "all loops rebind the same target slot");
            for slot in [cursor, stop, step] {
                assert_eq!(small[*slot], index < 2);
            }
        }
    }

    #[test]
    fn small_locals_reject_parameters_and_any_unknown_replacement() {
        let module = module(
            r#"
def owners(values: list[int], unknown: int, again: bool) -> int:
    count = len(values)
    position = 0
    while position < count:
        position += 1
    replaced = unknown
    replaced = 0
    if again:
        count = unknown
    return position

def parameter(unknown: int) -> int:
    unknown = 0
    return unknown
"#,
        );
        let facts = analyze(&module);
        assert_eq!(
            facts.small_locals(&module.functions[0]),
            [false, false, false, false, true, false]
        );
        assert_eq!(facts.small_locals(&module.functions[1]), [false]);
    }

    #[test]
    fn small_locals_propagate_move_owners_until_stable() {
        let mut module = module("def moving(unknown: int) -> None:\n    pass\n");
        let function = &mut module.functions[0];
        function.locals.extend([Type::Int; 5]);
        function.body = vec![
            Statement::Assign(1, Expr::integer(1)),
            Statement::Move(2, 1),
            Statement::Move(1, 2),
            // This reverse-order edge needs a second pass after slot 3 becomes
            // ineligible. Clearing it later cannot erase the old owner.
            Statement::Move(4, 3),
            Statement::Move(3, 0),
            Statement::Clear(3),
            Statement::Clear(5),
        ];
        let facts = analyze(&module);
        assert_eq!(
            facts.small_locals(&module.functions[0]),
            [false, true, true, false, false, true]
        );
    }

    #[test]
    fn small_locals_reject_unreachable_writes_without_facts() {
        let mut module = module("def dead() -> int:\n    value = 1\n    return value\n");
        let function = &mut module.functions[0];
        let Statement::Assign(slot, value) = &function.body[0] else {
            panic!("expected assignment")
        };
        function.body.push(Statement::Assign(*slot, value.clone()));
        let facts = analyze(&module);
        let function = &module.functions[0];
        let Some(Statement::Assign(_, value)) = function.body.last() else {
            panic!("expected unreachable assignment")
        };
        assert_eq!(facts.integer(value), None);
        assert_eq!(facts.small_locals(function), [false]);
    }

    #[test]
    fn mapping_iteration_invalidates_integer_outputs() {
        for items in [false, true] {
            let mut module = module("def output() -> None:\n    pass\n");
            let function = &mut module.functions[0];
            function.locals = vec![Type::Iterator, Type::Int, Type::Int, Type::Bool];
            function.body = vec![
                Statement::Assign(1, Expr::integer(1)),
                Statement::Assign(2, Expr::integer(2)),
                Statement::IterNext {
                    kind: crate::ir::IterNextKind::Generic,
                    iterator: 0,
                    key: 1,
                    value: items.then_some(2),
                    ready: 3,
                },
                Statement::Expr(Expr::local(1, Type::Int)),
                Statement::Expr(Expr::local(2, Type::Int)),
            ];
            let facts = analyze(&module);
            let function = &module.functions[0];
            let Statement::Expr(key) = &function.body[3] else {
                unreachable!()
            };
            let Statement::Expr(value) = &function.body[4] else {
                unreachable!()
            };
            assert_eq!(facts.integer(key), None);
            assert_eq!(
                facts.integer(value),
                (!items).then_some(IntRange { min: 2, max: 2 })
            );
            assert_eq!(facts.small_locals(function), [false, false, !items, false]);
        }
    }

    #[test]
    fn heap_reads_stay_unknown_while_length_snapshots_survive_mutation() {
        let module = module(
            r#"
def shrink(values: list[int]) -> None:
    values.pop()

def snapshot(values: list[int]) -> int:
    count = len(values)
    shrink(values)
    print(count)
    if 0 <= values[0] and values[0] < 10:
        return values[0]
    return count
"#,
        );
        let facts = analyze(&module);
        let mut reads = 0;
        for expression in expressions(&module.functions[1]) {
            match &expression.kind {
                ExprKind::Builtin(Builtin::ListGet(_), _) => {
                    reads += 1;
                    assert_eq!(facts.integer(expression), None);
                }
                ExprKind::Builtin(Builtin::Print, args) => {
                    assert_eq!(
                        facts.integer(&args[0]),
                        Some(IntRange {
                            min: 0,
                            max: MAX_LIST_LEN as i64
                        })
                    );
                }
                _ => {}
            }
        }
        assert_eq!(reads, 3);
    }

    #[test]
    fn signed_rounding_and_analysis_overflow_are_conservative() {
        for a in -12_i128..=12 {
            for b in -5_i128..=5 {
                if b == 0 {
                    continue;
                }
                let floor = divide(a, b, false).unwrap();
                let ceiling = divide(a, b, true).unwrap();
                assert!(floor <= ceiling && ceiling <= floor + 1);
                let remainder = a - floor * b;
                assert!(remainder == 0 || (remainder > 0) == (b > 0));
                assert!(remainder.abs() < b.abs());
                assert_eq!(
                    Interval::exact(a).binary(Binary::FloorDivide, Interval::exact(b)),
                    Interval::exact(floor)
                );
                assert!(
                    Interval::exact(a)
                        .binary(Binary::Modulo, Interval::exact(b))
                        .intersect(Interval::exact(remainder))
                        .is_some()
                );
            }
        }
        assert_eq!(
            Interval::exact(i128::MAX).binary(Binary::Add, Interval::exact(1)),
            Interval::UNKNOWN
        );
        assert_eq!(
            Interval::exact(i128::MIN).binary(Binary::Multiply, Interval::exact(-1)),
            Interval::UNKNOWN
        );
        assert_eq!(divide(i128::MIN, -1, false), None);
    }

    #[test]
    fn bitwise_intervals_enclose_every_signed_result() {
        let bounds = [(-9, -1), (-3, 5), (0, 0), (0, 17), (1, 31), (-128, 127)];
        for (a, b) in bounds {
            for (c, d) in bounds {
                for operation in [Binary::BitAnd, Binary::BitOr, Binary::BitXor] {
                    let range = Interval::bounded(a, b).binary(operation, Interval::bounded(c, d));
                    for left in a..=b {
                        for right in c..=d {
                            let result = match operation {
                                Binary::BitAnd => left & right,
                                Binary::BitOr => left | right,
                                Binary::BitXor => left ^ right,
                                _ => unreachable!(),
                            };
                            assert!(range.intersect(Interval::exact(result)).is_some());
                        }
                    }
                }
            }
        }
        assert_eq!(
            Interval::bounded(0, MAX_LIST_LEN).binary(Binary::BitAnd, Interval::exact(-2)),
            Interval::bounded(0, MAX_LIST_LEN),
        );
        assert!(
            Interval::exact(MAX_SMALL)
                .binary(Binary::LeftShift, Interval::exact(1))
                .small()
                .is_none()
        );
        assert_eq!(
            Interval::bounded(-3, 3).binary(Binary::RightShift, Interval::exact(i128::MAX)),
            Interval::bounded(-1, 0),
        );
        assert_eq!(
            Interval::exact(0).binary(Binary::LeftShift, Interval::exact(-1)),
            Interval::UNKNOWN,
        );
    }

    #[test]
    fn loop_else_transfers_join_the_enclosing_loop() {
        let module = module(
            r#"
def nested_break(again: bool, huge: int) -> int:
    value = 0
    while again:
        for ignored in range(0):
            pass
        else:
            value = huge
            break
        value = 1
    return value + 1

def nested_continue(again: bool) -> int:
    value = 1
    while again:
        for ignored in range(0):
            pass
        else:
            value *= 2
            continue
        value = 1
    return value + 1

def exhausted_assignment() -> int:
    value = 0
    for ignored in range(0):
        pass
    else:
        value = 1000000000000000000000000000000
    return value + 1
"#,
        );
        let facts = analyze(&module);
        for function in &module.functions {
            let returned = expressions(function)
                .into_iter()
                .rfind(|expression| matches!(expression.kind, ExprKind::Binary(Binary::Add, ..)))
                .unwrap();
            assert!(facts.integer(returned).is_none());
            let ExprKind::Binary(_, value, ..) = &returned.kind else {
                unreachable!()
            };
            let ExprKind::Local(slot) = value.kind else {
                unreachable!()
            };
            assert!(!facts.small_locals(function)[slot]);
        }
    }
}
