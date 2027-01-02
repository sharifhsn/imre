//! Iterator constructors do not consume inputs. Stepping a product pulls
//! sources in order. A nested cursor is shared, and a sequence supplies
//! private traversal state. Each product has a separate tuple root.
use super::{Key, Obs, Solver};
use crate::{Adapter, Fact, Interval, Kind, Place, Site};
use imre_ir::{Binary, Func, Term};

impl Solver<'_> {
    /// A view keeps its mapping alive and reuses its storage. Subscribe
    /// to the original key and value cells, including future writes.
    /// Only items() needs a product, with a distinct component per lane.
    pub(super) fn dict_view(
        &mut self,
        site: Site,
        view: crate::ProjectionKind,
        target: &Fact,
    ) -> Fact {
        use crate::ProjectionKind::*;
        let Some(roots) = target.sites.as_slice() else {
            return self.unknown(site, "unbounded view receiver");
        };
        self.out.ordered.extend(roots);
        let source = Fact {
            sites: target.sites.clone(),
            ..Fact::of(Kind::Dict)
        };
        self.write(Place::IteratorSource(site), &source);
        let item = match view {
            Keys => self.each(&source, Place::Key),
            Values => self.each(&source, Place::Element),
            Items => {
                let tuple = site.product();
                let key = self.each(&source, Place::Key);
                let value = self.each(&source, Place::Element);
                self.component(tuple, 0, &key);
                self.component(tuple, 1, &value);
                Fact::object(Kind::Tuple(2), tuple)
            }
        };
        self.write(Place::Element(site), &item);
        self.effect(Obs::Allocate(site));
        Fact::object(Kind::DictView(view), site)
    }

    pub(super) fn generator(&mut self, site: Site, callee: Func) -> Fact {
        let kind = Adapter::Generator(callee);
        if self
            .out
            .adapters
            .insert(site, kind)
            .is_some_and(|old| old != kind)
        {
            return self.unknown(site, "incompatible generator targets at one creation");
        }
        self.effect(Obs::Allocate(site));
        // iter(), next() and for resume with None. A later send may
        // contribute further types. Neither channel is the return value.
        self.publish(Key::Memory(Place::Sent(callee)), &Fact::of(Kind::None));
        let output = Place::Yielded(callee);
        self.watch(Key::Memory(output));
        let mut item = self.out.slot(output);
        if item.bottom() {
            let body = &self.p.function(callee).body;
            if !body
                .blocks()
                .any(|b| matches!(body.term(b), Term::Yield { .. }))
            {
                // Only syntactically dead yields, so no step can be ready.
                // Give the unobservable payload a unit representation.
                item = Fact::of(Kind::None);
            }
        }
        self.write(Place::Element(site), &item);
        Fact::object(Kind::Iterator, site)
    }

    pub(super) fn resume_call(
        &mut self,
        site: Site,
        action: crate::GeneratorOp,
        target: &Fact,
        args: &[Fact],
    ) -> Fact {
        use crate::GeneratorOp::*;
        let cursor = Fact {
            sites: target.sites.clone(),
            ..Fact::of(Kind::Iterator)
        };
        if action == Iter {
            return cursor;
        }
        self.advance(&cursor);
        let mut result = Fact::of(Kind::None);
        let Some(roots) = target.sites.as_slice() else {
            return self.unknown(site, "unknown resume target");
        };
        for &s in roots {
            let Some(&Adapter::Generator(f)) = self.out.adapters.get(&s) else {
                return self.unknown(site, "resume target is not a generator");
            };
            match action {
                Send => self.publish(Key::Memory(Place::Sent(f)), &args[0]),
                Close => {
                    // Closing an already closed generator or propagating
                    // GeneratorExit yields None. A return in the close
                    // continuation may supply a value since Python 3.13.
                    self.watch(Key::Return(f));
                    result.join(&self.out.frame(f).result, false, self.out.policy.wrap());
                }
                _ => {}
            }
        }
        if action == Close {
            result
        } else {
            self.items(&cursor)
        }
    }

    /// Register actual consumption apart from binding a lazy function.
    /// Source lanes are stored once and can alias other consumers.
    pub(super) fn advance(&mut self, source: &Fact) {
        let Some(roots) = source.sites.as_slice() else {
            return self.effect(Obs::Opaque);
        };
        let mut pending = roots.to_vec();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(root) = pending.pop() {
            if !seen.insert(root) {
                continue;
            }
            self.effect(Obs::Advance(root));
            let n = match self.out.adapters.get(&root) {
                Some(Adapter::Generator(f)) => {
                    self.out.frames[self.current.function.index()]
                        .resumes
                        .entry(self.instruction)
                        .or_default()
                        .insert(*f);
                    continue;
                }
                Some(Adapter::Enumerate) => 1,
                Some(Adapter::Zip(n)) => *n,
                None => continue,
            };
            for i in 0..n {
                let lane = self.read(Place::Lane(root, i));
                if lane.has(Kind::Iterator) {
                    if let Some(children) = lane.sites.as_slice() {
                        pending.extend(children);
                    } else {
                        self.effect(Obs::Opaque);
                    }
                }
            }
        }
    }

    pub(super) fn iterator(&mut self, site: Site, source: &Fact) -> Fact {
        if source.kind() == Some(Kind::Iterator) {
            return source.clone();
        }
        self.write(Place::IteratorSource(site), source);
        let item = self.items(source);
        self.write(Place::Element(site), &item);
        self.effect(Obs::Allocate(site));
        Fact::object(Kind::Iterator, site)
    }

    fn component(&mut self, root: Site, index: u32, value: &Fact) {
        self.write(Place::Component(root, index), value);
        self.write(Place::Element(root), value);
    }

    fn lane(&mut self, site: Site, index: u32, value: &Fact) -> Fact {
        let source = value.without(Kind::None);
        self.write(Place::Lane(site, index), &source);
        self.items(&source)
    }
    pub(super) fn adapt(&mut self, site: Site, adapter: Adapter, args: &[Fact]) -> Fact {
        if self
            .out
            .adapters
            .insert(site, adapter)
            .is_some_and(|old| old != adapter)
        {
            return self.unknown(site, "ambiguous iterator adapter");
        }
        let tuple = site.product();
        let n = match adapter {
            Adapter::Generator(_) => unreachable!("separate function binding"),
            Adapter::Enumerate => {
                let item = self.lane(site, 0, &args[0]);
                let start = if let Some(f) = args.get(1) {
                    if !f.kind().is_some_and(Kind::integer) {
                        return self.unknown(site, "non-integer enumerate start");
                    }
                    f.interval
                } else {
                    Interval::point(0)
                };
                let span = match args[0].kind() {
                    Some(Kind::Tuple(n)) => Some(i64::from(n).saturating_sub(1).max(0)),
                    Some(Kind::List) => {
                        let Some(length) = self.cardinality(&args[0]) else {
                            return Fact::default();
                        };
                        Some(length.max.unwrap_or(i64::MAX).saturating_sub(1).max(0))
                    }
                    Some(Kind::Argv | Kind::Str | Kind::Bytes) => Some(i64::MAX - 1),
                    Some(Kind::Range) => item
                        .interval
                        .min
                        .zip(item.interval.max)
                        .and_then(|(lo, hi)| hi.checked_sub(lo)),
                    _ => None,
                };
                let counter = start.binary(
                    Binary::Add,
                    Interval {
                        min: Some(0),
                        max: span,
                    },
                    self.out.policy,
                );
                self.component(tuple, 0, &Fact::int(counter));
                self.component(tuple, 1, &item);
                2
            }
            Adapter::Zip(n) => {
                for (i, arg) in args.iter().enumerate() {
                    let item = self.lane(site, i as u32, arg);
                    self.component(tuple, i as u32, &item);
                }
                n
            }
        };
        self.write(Place::Element(site), &Fact::object(Kind::Tuple(n), tuple));
        self.effect(Obs::Allocate(site));
        Fact::object(Kind::Iterator, site)
    }
}

impl Solver<'_> {
    fn cursor_class(&mut self, root: Site) -> Option<crate::ClassShape> {
        use crate::{ClassShape as S, Implicit as I};
        use imre_ir::Builtin;
        if let Some(adapter) = self.out.adapters.get(&root) {
            return Some(S::Fixed(Kind::Native(match adapter {
                Adapter::Generator(_) => return Some(S::Fixed(Kind::Implicit(I::Generator))),
                Adapter::Zip(_) => Builtin::Zip,
                Adapter::Enumerate => Builtin::Enumerate,
            })));
        }
        let source = self.read(Place::IteratorSource(root));
        let fixed = match source.kind()? {
            Kind::Bytes => I::BytesIterator,
            Kind::List | Kind::Argv => I::ListIterator,
            Kind::Tuple(_) => I::TupleIterator,
            Kind::Set => I::SetIterator,
            Kind::Dict => I::DictIterator(crate::ProjectionKind::Keys),
            Kind::DictView(view) => I::DictIterator(view),
            Kind::Str => {
                if let Some(name) = source.text() {
                    I::TextIterator {
                        ascii: self.p.name(name).is_ascii(),
                    }
                } else {
                    return Some(S::Text);
                }
            }
            Kind::Range => {
                // range(stop) with a machine-sized stop has unit stride.
                // All other forms may select CPython's long cursor.
                for &site in source.sites.as_slice()? {
                    let body = &self.p.function(site.function).body;
                    let &[_, stop] = body.args(site.value) else {
                        return Some(S::Range);
                    };
                    let key = Site::new(site.function, stop);
                    self.watch(super::Key::Value(key));
                    if !self.out.value(key).interval.word() {
                        return Some(S::Range);
                    }
                }
                I::RangeIterator { long: false }
            }
            _ => return None,
        };
        Some(S::Fixed(Kind::Implicit(fixed)))
    }

    pub(super) fn cursor_types(&mut self, site: Site, x: &Fact) -> Fact {
        let Some(roots) = x.sites.as_slice() else {
            return self.unknown(site, "unbounded observed cursor origins");
        };
        let mut result = Fact::default();
        for &root in roots {
            if !self.out.value(root).has(Kind::Iterator) {
                continue;
            }
            let Some(shape) = self.cursor_class(root) else {
                return self.unknown(site, "unresolved observed cursor class");
            };
            self.out.cursor_classes.insert(root, shape);
            let (a, b) = shape.alternatives();
            for k in std::iter::once(a).chain(b) {
                result.join(&Fact::of(k), false, self.out.policy.wrap());
            }
        }
        result
    }
}
