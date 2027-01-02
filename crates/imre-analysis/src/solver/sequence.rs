use super::{Obs, Solver};
use crate::{Fact, Interval, Kind, Place, Projection, Section, Site, SpanMethod};
use imre_ir::Op;
use std::num::NonZeroI128;
use ty_python_algorithms::sequence::indices;

fn bound(value: Option<&Fact>) -> Option<Option<i128>> {
    match value {
        Some(f) if f.kind() != Some(Kind::None) => Some(Some(i128::from(f.exact_int()?))),
        _ => Some(None),
    }
}

impl Solver<'_> {
    /// Follow the receiver through copies, closures and parameters. Stop at
    /// the first match, since later tuple entries may be invalid.
    pub(super) fn literal_affix(
        &mut self,
        direction: SpanMethod,
        receiver: &Fact,
        args: &[Fact],
    ) -> Option<bool> {
        use ty_python_algorithms::sequence::{affix_window, bytes_affix_window};
        let kind = direction.receiver();
        if receiver.kind() != Some(kind) {
            return None;
        }
        let program = self.p;
        let (start, end) = (bound(args.get(1))?, bound(args.get(2))?);
        let window = if direction.binary {
            bytes_affix_window(receiver.contents(program)?, start, end)
        } else {
            affix_window(program.name(receiver.text()?), start, end).map(str::as_bytes)
        };
        let matches = |value: &Fact| {
            if value.kind() != Some(kind) {
                return None;
            }
            let needle = value.contents(program)?;
            Some(window.is_some_and(|s| {
                if direction.op == crate::SpanOp::EndsWith {
                    s.ends_with(needle)
                } else {
                    s.starts_with(needle)
                }
            }))
        };
        let needle = &args[0];
        let Some(Kind::Tuple(n)) = needle.kind() else {
            return matches(needle);
        };
        for i in 0..n {
            if matches(&self.each(needle, |site| Place::Component(site, i)))? {
                return Some(true);
            }
        }
        Some(false)
    }

    pub(super) fn make_slice(&mut self, site: Site, args: &[Fact]) -> Fact {
        let Some(fields) = imre_ir::slice_fields(args) else {
            return self.unknown(site, "slice requires one to three arguments");
        };
        let none = Fact::of(Kind::None);
        for (i, field) in fields.into_iter().enumerate() {
            self.write(Place::Component(site, i as u32), field.unwrap_or(&none));
        }
        self.effect(Obs::Allocate(site));
        Fact::object(Kind::Slice, site)
    }
    pub(super) fn slice_field(&mut self, site: Site, src: &Fact, name: &str) -> Fact {
        let index = match name {
            "start" => 0,
            "stop" => 1,
            "step" => 2,
            _ => return self.unknown(site, format!("unresolved slice.{name}")),
        };
        self.out
            .projections
            .insert(site, Projection::Element(index));
        self.each(src, |s| Place::Component(s, index))
    }

    /// An immutable slice can travel through arbitrary calls before a
    /// consumer interprets its bounds. Subscribe to the component cells,
    /// including omitted values, so widening reaches every dependent use.
    pub(super) fn section(&mut self, site: Site, op: Op, args: &[Fact]) -> Fact {
        let (src, key) = (&args[0], &args[1]);
        if key.kind() != Some(Kind::Slice) {
            return self.unknown(site, "mixed scalar and slice index");
        }
        let bounds = [0, 1, 2].map(|i| self.each(key, |s| Place::Component(s, i)));
        let [start, stop, step] = bounds.each_ref().map(|v| bound(Some(v)));
        let stride = step.map(|n| n.unwrap_or(1));
        self.effect(Obs::Raise);
        let plan = match (src.kind(), op) {
            (Some(Kind::List), Op::SetIndex) => Section::Replace,
            (Some(Kind::List), Op::DeleteIndex) => Section::Delete,
            (Some(Kind::List), Op::Index) => Section::List,
            (Some(Kind::Argv), Op::Index) => Section::Arguments,
            (Some(Kind::Str | Kind::Bytes), Op::Index) => Section::Span {
                contiguous: stride == Some(1),
            },
            (Some(Kind::Tuple(n)), Op::Index) => {
                if stride == Some(0) {
                    Section::InvalidStep
                } else {
                    let (Some(lo), Some(hi), Some(inc)) =
                        (start, stop, stride.and_then(NonZeroI128::new))
                    else {
                        return self.unknown(site, "variable-length tuple slice");
                    };
                    Section::Tuple(indices(n as usize, lo, hi, inc).map(|i| i as u32).collect())
                }
            }
            _ => return self.unknown(site, "unsupported sequence slice"),
        };
        let result = match &plan {
            Section::InvalidStep => Fact::of(Kind::None),
            Section::Span { contiguous } => {
                if !contiguous {
                    self.effect(Obs::Allocate(site));
                }
                Fact::of(src.kind().expect("span kind"))
            }
            Section::Tuple(fields) => {
                for (i, &index) in fields.iter().enumerate() {
                    let item = self.each(src, |s| Place::Component(s, index));
                    self.write(Place::Component(site, i as u32), &item);
                    self.write(Place::Element(site), &item);
                }
                self.effect(Obs::Allocate(site));
                Fact::object(Kind::Tuple(fields.len() as u32), site)
            }
            Section::List | Section::Arguments => {
                let item = self.items(src);
                let size = self.cardinality(src).map(|len| {
                    if let (Some(lo), Some(hi), Some(inc), Some(n)) =
                        (start, stop, stride.and_then(NonZeroI128::new), len.single())
                    {
                        return Interval::point(indices(n as usize, lo, hi, inc).len() as i64);
                    }
                    Interval::new(0, len.max.unwrap_or(i64::MAX))
                });
                self.init_length(site, size);
                self.write(Place::Element(site), &item);
                self.effect(Obs::Allocate(site));
                Fact::object(Kind::List, site)
            }
            Section::Replace | Section::Delete => {
                let Some(owners) = src.sites.as_slice() else {
                    return self.unknown(site, "unbounded list assignment");
                };
                if let Some(value) = args.get(2)
                    && value.has(Kind::Iterator)
                {
                    self.advance(value);
                }
                let replacement = args.get(2).map(|value| self.items(value));
                for &owner in owners {
                    if let Some(v) = &replacement {
                        self.write(Place::Element(owner), v);
                    }
                    self.effect(Obs::Delete(Place::Element(owner)));
                    // The replacement may change length, including removal
                    // of all the elements of an aliased list.
                    self.resize(owner);
                }
                Fact::of(Kind::None)
            }
        };
        self.out.sections.insert(site, plan);
        result
    }
}
