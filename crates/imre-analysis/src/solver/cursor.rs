//! Iterator constructors do not consume inputs. Stepping a product pulls
//! sources in order. A nested cursor is shared, and a sequence supplies
//! private traversal state. Each product has a separate tuple root.
use super::{Obs, Solver};
use crate::{Adapter, Fact, Interval, Kind, Place, Site};
use imre_ir::Binary;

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
        if source.has(Kind::Iterator) {
            // A later step may mutate this same cursor through an alias.
            self.observe_roots(&source, Obs::Advance);
        }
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
