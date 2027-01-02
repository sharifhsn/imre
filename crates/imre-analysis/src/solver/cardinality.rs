//! Cardinalities of successful list and range operations. A length lives
//! at the same abstract address as the sequence. Aliases subscribe to one
//! cell, and unknown resizes destroy precise bounds for all of them.
use super::{Key, Obs, Solver};
use crate::{Fact, Interval, Kind, ListOp, Place, Site};

impl Solver<'_> {
    pub(super) fn init_length(&mut self, root: Site, n: Option<Interval>) {
        if let Some(length) = n {
            // Definition, not a resize of an already visible object.
            self.publish(Key::Memory(Place::Length(root)), &Fact::int(length));
        }
    }
    pub(super) fn resize(&mut self, root: Site) {
        self.effect(Obs::Write(Place::Length(root)));
        if self.limits.builders.get(&root) != Some(&self.site(self.instruction)) {
            self.init_length(root, Some(Interval::LENGTH));
        }
    }
    /// None here means an unsatisfied dependency, never unknown length.
    pub(super) fn cardinality(&mut self, src: &Fact) -> Option<Interval> {
        match src.kind() {
            Some(Kind::Bytes) => Some(src.contents(self.p).map_or(Interval::LENGTH, |bytes| {
                Interval::point(bytes.len() as i64)
            })),
            Some(Kind::Str) => Some(src.text().map_or(Interval::LENGTH, |text| {
                Interval::point(self.p.name(text).chars().count() as i64)
            })),
            Some(Kind::Tuple(n)) => Some(Interval::point(i64::from(n))),
            Some(Kind::DictView(_)) => {
                let table = self.each(src, Place::IteratorSource);
                if table.bottom() {
                    return None;
                }
                if table.kind() == Some(Kind::Dict) {
                    self.cardinality(&table)
                } else {
                    Some(Interval::LENGTH)
                }
            }
            Some(Kind::Range | Kind::List | Kind::Dict) => {
                let n = self.each(src, Place::Length);
                if n.bottom() {
                    None
                } else if n.kind() == Some(Kind::Int) {
                    Some(Interval::new(
                        n.interval.min.unwrap_or(0),
                        n.interval.max.unwrap_or(i64::MAX),
                    ))
                } else {
                    Some(Interval::LENGTH)
                }
            }
            _ => {
                self.observe_roots(src, |s| Obs::Read(Place::Length(s)));
                Some(Interval::LENGTH)
            }
        }
    }

    pub(super) fn built_length(&mut self, root: Site, src: &Fact) {
        let len = if self.limits.builders.contains_key(&root) {
            self.cardinality(src)
                .map(|x| Interval::new(0, x.max.unwrap_or(i64::MAX)))
        } else {
            Some(Interval::LENGTH)
        };
        self.init_length(root, len)
    }
    pub(super) fn sequence_length(&mut self, op: ListOp, args: &[Fact]) -> Option<Interval> {
        let first = self.cardinality(&args[op.source()])?;
        let second = if op.both() {
            self.cardinality(&args[1])?
        } else {
            args[1 - op.source()].interval
        };
        let endpoint = |a: i64, b: i64| {
            if op.both() {
                a.saturating_add(b)
            } else {
                a.saturating_mul(b.max(0))
            }
        };
        Some(Interval::new(
            endpoint(first.min.unwrap_or(0), second.min.unwrap_or(0)),
            endpoint(
                first.max.unwrap_or(i64::MAX),
                second.max.unwrap_or(i64::MAX),
            ),
        ))
    }
}

/// A range can exceed the signed index domain. Cap these bounds only
/// for successful len() and materialization. Use the uncapped item
/// interval for iteration counts, enumerate, and induction.
pub(super) fn range_length(
    start: Interval,
    stop: Interval,
    step: Interval,
    items: Interval,
) -> Interval {
    if let (Some(x), Some(y), Some(d)) = (start.single(), stop.single(), step.single())
        && d != 0
    {
        let gap = i128::from(y) - i128::from(x);
        let stride = i128::from(d);
        let distance = if d > 0 { gap } else { -gap };
        let n = (distance.max(0) + stride.abs() - 1) / stride.abs();
        return Interval::point(n.try_into().unwrap_or(i64::MAX));
    }
    let hi = items
        .min
        .zip(items.max)
        .and_then(|(x, y)| y.checked_sub(x)?.checked_add(1))
        .unwrap_or(i64::MAX);
    Interval::new(0, hi)
}
