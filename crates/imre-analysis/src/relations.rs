//! Small relational queries over the completed solve. Intervals can
//! describe two integers with the same bounds but cannot establish that
//! they came from the same input. Follow only exact successful SSA copies.
//! A mutable load can seed a relation but a reload cannot reuse it.
use crate::{Analysis, Frame, Interval, Kind, ListOp};
use crate::{Site, induction::Limits};
use imre_ir::{Binary, Body, Builtin, Compare, Func, Graph, Op, Policy, Value};
use std::collections::HashMap;

impl Analysis {
    /// Prove 0 <= index < len(object). Requires stable lengths for
    /// every alternative. Widening at an unrelated call never grants a
    /// permission to use the length of a different object at the same site.
    pub fn forward_index(&self, body: &Body, frame: &Frame, object: Value, index: Value) -> bool {
        let Some(shortest) = self.stable_length(frame.fact(object)).and_then(|x| x.min) else {
            return false;
        };
        let key = frame.fact(index);
        if frame.fact(object).kind() != Some(Kind::List)
            || !key.kind().is_some_and(Kind::integer)
            || key.interval.min.is_none_or(|lo| lo < 0)
        {
            return false;
        }
        let query = Relation {
            analysis: self,
            frame,
            body,
        };
        let base = frame.origin(object);
        let count = query.minimum_extent(base);
        // At every step the outstanding obligation is v + delta <=
        // len(object), in mathematical integers. Reducing a bound only
        // uses implications. Missing evidence leaves the checked path.
        let mut v = index;
        let mut delta = 1i128;
        for _ in 0..32 {
            let fact = frame.fact(v);
            if !fact.kind().is_some_and(Kind::integer) {
                break;
            }
            if fact
                .interval
                .max
                .is_some_and(|hi| i128::from(hi) + delta <= i128::from(shortest))
            {
                return true;
            }
            let source = frame.origin(v);
            if delta <= 0 && (count == Some(source) || query.length_of(source, base)) {
                return true;
            }
            let Some((next, displacement)) = query.upper_bound(source) else {
                break;
            };
            delta += i128::from(displacement);
            v = next;
        }
        false
    }
}

struct Relation<'a> {
    analysis: &'a Analysis,
    frame: &'a Frame,
    body: &'a Body,
}

impl Relation<'_> {
    /// The extent of a nonempty sequence repeated n times is at least
    /// n. This holds for zero and negative n too. Only fresh copies can
    /// use the original count independently of the destination.
    fn minimum_extent(&self, source: Value) -> Option<Value> {
        let &[a, b] = self.body.args(source) else {
            return None;
        };
        let op = ListOp::resolve(
            self.body.op(source),
            self.frame.fact(a).kind()?,
            self.frame.fact(b).kind()?,
        )?;
        if !matches!(op, ListOp::Repeat | ListOp::ReflectedRepeat) {
            return None;
        }
        let seq = [a, b][op.source()];
        let count = [b, a][op.source()];
        (self.analysis.stable_length(self.frame.fact(seq))?.min? > 0)
            .then(|| self.frame.origin(count))
    }

    fn length_of(&self, v: Value, object: Value) -> bool {
        self.body.op(v) == Op::Call
            && matches!(self.body.args(v), &[f,x]
            if self.frame.fact(f).kind()==Some(Kind::Native(Builtin::Len)) && self.frame.origin(x)==object)
    }

    /// Successful value <= returned operand + constant. For explicit
    /// wrapping operations require a second, mathematical interval proof.
    fn upper_bound(&self, v: Value) -> Option<(Value, i64)> {
        let args = self.body.args(v);
        match self.body.op(v) {
            Op::Binary(op @ (Binary::Add | Binary::Sub))
            | Op::Augment(op @ (Binary::Add | Binary::Sub)) => {
                let (a, b) = (self.frame.fact(args[0]), self.frame.fact(args[1]));
                if !a.kind()?.integer()
                    || !b.kind()?.integer()
                    || self.analysis.policy.wrap()
                        && !a.interval.binary(op, b.interval, Policy::default()).word()
                {
                    return None;
                }
                match op {
                    Binary::Add => b
                        .exact_int()
                        .map(|k| (args[0], k))
                        .or_else(|| a.exact_int().map(|k| (args[1], k))),
                    Binary::Sub => Some((args[0], b.exact_int()?.checked_neg()?)),
                    _ => unreachable!(),
                }
            }
            Op::Item => self.range_item(args[0]),
            _ => None,
        }
    }

    fn range_item(&self, advance: Value) -> Option<(Value, i64)> {
        // A verified Item is available only on the success edge of an
        // Advance. An immutable range keeps both boundaries for every step.
        let iter = self.frame.origin(self.body.args(advance)[0]);
        if self.body.op(iter) != Op::Iter {
            return None;
        }
        let sequence = self.body.args(iter)[0];
        if self.frame.fact(sequence).kind() != Some(Kind::Range) {
            return None;
        }
        let range = self.frame.origin(sequence);
        if self.body.op(range) != Op::Call {
            return None;
        }
        let (&callee, args) = self.body.args(range).split_first()?;
        if self.frame.fact(callee).kind() != Some(Kind::Native(Builtin::Range))
            || !args
                .iter()
                .all(|&v| self.frame.fact(v).kind().is_some_and(Kind::integer))
        {
            return None;
        }
        let step = args
            .get(2)
            .map_or(Interval::point(1), |&v| self.frame.fact(v).interval);
        if step.min.is_some_and(|lo| lo > 0) {
            let stop = if args.len() == 1 {
                args[0]
            } else {
                *args.get(1)?
            };
            Some((stop, -1))
        } else if step.max.is_some_and(|hi| hi < 0) {
            Some((args[0], 0))
        } else {
            None
        }
    }
}

/// Requirements established by the successful completion of an operation.
/// Keep the producing instruction as the witness. A handler edge only
/// sees the pre-operation state, even when it rejoins the normal path.
#[derive(Default)]
pub(super) struct Postconditions {
    checks: HashMap<Value, Vec<(Value, Interval)>>,
    reads: Vec<(Value, Value)>,
}

impl Postconditions {
    pub(super) fn collect(a: &Analysis, body: &Body, frame: &Frame) -> Self {
        let mut result = Self::default();
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.ops(b) {
                let args = body.args(v);
                let since = |n| Interval {
                    min: Some(n),
                    max: None,
                };
                let (input, bounds) = match (body.op(v), args) {
                    (Op::Call, [target, x]) => match frame.fact(*target).kind() {
                        Some(Kind::Native(
                            Builtin::Factorial | Builtin::Math(imre_ir::native::Math::Sqrt),
                        )) => (*x, since(0)),
                        Some(Kind::Native(Builtin::Math(
                            imre_ir::native::Math::Log
                            | imre_ir::native::Math::Log2
                            | imre_ir::native::Math::Log10,
                        ))) => (*x, since(1)),
                        _ => continue,
                    },
                    (
                        Op::Binary(Binary::Shl | Binary::Shr)
                        | Op::Augment(Binary::Shl | Binary::Shr),
                        [x, n],
                    ) if frame.fact(*x).kind().is_some_and(Kind::integer) => (*n, since(0)),
                    (Op::Index | Op::SetIndex, [object, key, ..])
                        if frame.fact(*object).kind() == Some(Kind::List) =>
                    {
                        let k = frame.fact(*key);
                        if k.kind() != Some(Kind::Int) {
                            continue;
                        }
                        if !k.interval.word() && a.forward_index(body, frame, *object, *key) {
                            result.reads.push((*key, *object));
                        }
                        let Some(max) = a
                            .stable_length(frame.fact(*object))
                            .and_then(|n| n.max)
                            .filter(|&n| n > 0)
                        else {
                            continue;
                        };
                        (*key, Interval::new(-max, max - 1))
                    }
                    _ => continue,
                };
                if frame.fact(input).kind() != Some(Kind::Int) {
                    continue;
                }
                let base = frame.origin(input);
                let initial = frame.fact(base).interval;
                if initial
                    .constrained(Compare::Eq, true, bounds)
                    .is_some_and(|n| n != initial)
                {
                    // Bound the number of dominance tests at a later use
                    // of a shared input. Losing witnesses only loses cuts.
                    let rows = result.checks.entry(base).or_default();
                    if rows.len() < 16 {
                        rows.push((v, bounds));
                    }
                }
            }
        }
        result
    }
    pub(super) fn is_empty(&self) -> bool {
        self.checks.is_empty() && self.reads.is_empty()
    }

    pub(super) fn apply(
        &self,
        f: Func,
        body: &Body,
        frame: &Frame,
        g: &Graph,
        limits: &mut Limits,
    ) {
        let mut refine = |v: Value, bounds: Interval| {
            let site = Site::new(f, v);
            let fact = frame.fact(v);
            let old = limits.values.get(&site).copied().unwrap_or(fact.interval);
            if fact.kind() == Some(Kind::Int)
                && let Some(new) = old.constrained(Compare::Eq, true, bounds)
                && new != old
            {
                limits.values.insert(site, new);
            }
        };
        for &(v, object) in &self.reads {
            // The successful list creation must already be known at the
            // definition. A later successful subscript alone is insufficient.
            if g.available_before(object, v) {
                refine(v, Interval::new(0, i64::MAX - 1));
            }
        }
        if self.checks.is_empty() {
            return;
        }
        for b in body.blocks().filter(|&b| frame.live(b)) {
            for &v in body.params(b).iter().chain(body.ops(b)) {
                let base = frame.origin(v);
                if v == base {
                    continue;
                }
                if let Some(checks) = self.checks.get(&base) {
                    for &(witness, bounds) in checks {
                        if g.available_before(witness, v) {
                            refine(v, bounds)
                        }
                    }
                }
            }
        }
    }
}
