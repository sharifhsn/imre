//! Iterator constructors do not consume inputs. Stepping a product pulls
//! sources in order. A nested cursor is shared, and a sequence supplies
//! private traversal state. Each product has a separate tuple root.
use super::{Key, Obs, Solver};
use crate::{Adapter, Fact, Interval, Kind, Place, Site};
use imre_ir::{Binary, Func};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    Discard,
    Raise,
    Complete(Site),
}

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
        let item = self.out.slot(output);
        self.write(Place::Element(site), &item);
        Fact::object(Kind::Iterator, site)
    }

    pub(super) fn resume_call(
        &mut self,
        site: Site,
        action: crate::CursorOp,
        target: &Fact,
        args: &[Fact],
    ) -> Fact {
        use crate::CursorOp::*;
        let cursor = Fact {
            sites: target.sites.clone(),
            ..Fact::of(Kind::Iterator)
        };
        if action == Iter {
            return cursor;
        }
        if action != Close {
            self.effect(Obs::RaiseStop);
        }
        self.advance_observing(&cursor, action != Close);
        if action == Next {
            return self.next_item(site, &cursor);
        }
        let Some(roots) = target.sites.as_slice() else {
            return self.unknown(site, "unknown resume target");
        };
        for &s in roots {
            let Some(&Adapter::Generator(f)) = self.out.adapters.get(&s) else {
                return self.unknown(site, "resume target is not a generator");
            };
            if action == Send {
                self.publish(Key::Memory(Place::Sent(f)), &args[0]);
            }
        }
        if action == Close {
            self.completion(&cursor)
        } else {
            self.next_item(site, &cursor)
        }
    }

    /// The normal result of an exhausted generator with no yield is
    /// unreachable. Delay the unit placeholder until subscriptions have
    /// converged, so it cannot pollute the item types of live producers.
    pub(super) fn next_item(&mut self, site: Site, cursor: &Fact) -> Fact {
        let item = self.items(cursor);
        if item.bottom() && cursor.kind() == Some(Kind::Iterator) {
            self.unresolved.insert(site, super::Pending::Failure);
        }
        item
    }

    pub(super) fn completion(&mut self, step: &Fact) -> Fact {
        if let Some(roots) = step.sites.as_slice() {
            for root in roots {
                match self.out.adapters.get(root) {
                    Some(&Adapter::Generator(f)) => self.watch(Key::Return(f)),
                    Some(_) => {
                        let key = Key::Memory(Place::Completed(*root));
                        self.publish(key, &Fact::of(Kind::None));
                        self.watch(key);
                    }
                    None => (),
                }
            }
        }
        self.out.completion(step)
    }

    /// Delegation inspects the cursor obtained by iter(), never the
    /// original iterable. A send into zip does not reach its inputs.
    pub(super) fn forward_send(&mut self, site: Site, cursor: &Fact, input: &Fact) {
        if input.kind() == Some(Kind::None) {
            return;
        }
        let Some(roots) = cursor.sites.as_slice() else {
            self.unknown(site, "unbounded delegation targets");
            return;
        };
        for root in roots {
            if let Some(&Adapter::Generator(f)) = self.out.adapters.get(root) {
                self.publish(Key::Memory(Place::Sent(f)), input);
            } else {
                // The missing send attribute reports the exact cursor
                // class. Only non-None sends can observe this metadata.
                self.cursor_types(site, cursor);
            }
        }
    }

    /// A deferred call is live only at consumption and only if every
    /// channel can supply an argument. Read all the channels each time
    /// so a later write to an initially empty sequence retriggers this.
    fn apply_map(&mut self, root: Site, f: Func) -> u32 {
        let params = self.p.function(f).body.params(imre_ir::Body::ENTRY);
        let n = (params.len() - 1) as u32;
        let mut actuals = Vec::with_capacity(params.len());
        actuals.push(self.read(Place::Callback(root)));
        for i in 0..n {
            let lane = self.read(Place::Lane(root, i));
            actuals.push(self.items(&lane));
        }
        if actuals.iter().any(Fact::bottom) {
            return n;
        }
        self.activate(super::Task {
            function: f,
            block: imre_ir::Body::ENTRY,
        });
        self.out.frames[f.index()].require_result();
        for (&formal, input) in params.iter().zip(&actuals) {
            self.publish(Key::Value(Site::new(f, formal)), input);
        }
        self.out.frames[self.current.function.index()]
            .resumes
            .entry(self.instruction)
            .or_default()
            .insert(f);
        self.watch(Key::Return(f));
        let result = self.out.frame(f).result.clone();
        self.publish(Key::Memory(Place::Element(root)), &result);
        n
    }

    pub(super) fn observes_stop(&mut self) -> bool {
        self.watch(Key::Memory(Place::StopValue));
        self.out.memory.contains_key(&Place::StopValue)
    }

    pub(super) fn stop_value(&mut self, value: &Fact) {
        self.observe_roots(value, Obs::Escape);
        self.publish(Key::Memory(Place::StopValue), value);
    }

    /// Calls and resumes form one graph. At quiescence discover which
    /// delegated callbacks can raise StopIteration, including via recursive
    /// helpers. Publishing a new terminal type wakes its normal consumers.
    /// No graph is built here for programs without an observed map result.
    pub(super) fn callback_completions(&mut self) -> bool {
        let before = self.out.stats.changes;
        let graph = crate::CallGraph::new(&self.out.frames);
        let mut raises = Vec::with_capacity(graph.order.len());
        for group in &graph.order {
            let can_stop = group.members.iter().any(|f| {
                let set = &self.local_effects[f.index()];
                set.contains(&Obs::RaiseStop) || set.contains(&Obs::Opaque)
            }) || group.callees.iter().any(|g| raises[g.index()]);
            raises.push(can_stop);
        }
        let sites: Vec<_> = self
            .delegated_maps
            .iter()
            .filter_map(|&(f, site)| raises[graph.component(f)?.index()].then_some(site))
            .collect();
        if !sites.is_empty() {
            self.publish(Key::Memory(Place::StopValue), &Fact::of(Kind::None));
            let payload = self.out.slot(Place::StopValue);
            for site in sites {
                self.publish(Key::Memory(Place::Completed(site)), &payload);
            }
        }
        before != self.out.stats.changes
    }

    /// Register actual consumption apart from binding a lazy function.
    /// Source lanes are stored once and can alias other consumers.
    pub(super) fn advance(&mut self, source: &Fact) {
        self.advance_observing(source, false);
    }

    /// An explicit next/send/throw can expose the first exhausted lane.
    /// A strict map consumes exhaustion to check lengths. Keep both visits
    /// when the same cursor is reachable by a strict and an ordinary path.
    pub(super) fn advance_observing(&mut self, source: &Fact, expose: bool) {
        self.walk_cursors(
            source,
            |_, _| if expose { End::Raise } else { End::Discard },
        );
    }

    pub(super) fn advance_delegate(&mut self, source: &Fact) {
        self.walk_cursors(source, |solver, root| {
            if matches!(
                solver.out.adapters.get(&root),
                Some(Adapter::Generator(_)) | None
            ) {
                // Direct generators use their native resume ABI.
                return End::Discard;
            }
            let key = Place::Completed(root);
            solver.watch(Key::Memory(key));
            if solver.out.memory.contains_key(&key) {
                End::Complete(root)
            } else {
                End::Discard
            }
        });
    }

    fn walk_cursors(&mut self, source: &Fact, mut initial: impl FnMut(&mut Self, Site) -> End) {
        let Some(roots) = source.sites.as_slice() else {
            return self.effect(Obs::Opaque);
        };
        let mut pending: Vec<_> = roots.iter().map(|&s| (s, initial(self, s))).collect();
        let mut seen = std::collections::BTreeSet::new();
        while let Some((root, mut end)) = pending.pop() {
            if !seen.insert((root, end)) {
                continue;
            }
            self.effect(Obs::Advance(root));
            let n = match self.out.adapters.get(&root) {
                Some(&Adapter::Generator(f)) => {
                    match end {
                        End::Raise => {
                            self.out.raised_completions.insert(f);
                            if self.observes_stop() {
                                self.watch(Key::Return(f));
                                self.stop_value(&self.out.frame(f).result.clone());
                            }
                        }
                        End::Complete(top) => {
                            self.watch(Key::Return(f));
                            let result = self.out.frame(f).result.clone();
                            self.observe_roots(&result, Obs::Escape);
                            self.publish(Key::Memory(Place::Completed(top)), &result);
                        }
                        End::Discard => (),
                    }
                    self.out.frames[self.current.function.index()]
                        .resumes
                        .entry(self.instruction)
                        .or_default()
                        .insert(f);
                    continue;
                }
                Some(&Adapter::Map(f)) => {
                    if let End::Complete(top) = end {
                        self.delegated_maps.insert((f, top));
                    }
                    if end != End::Discard {
                        let body = &self.p.function(root.function).body;
                        let flag = Site::new(root.function, body.args(root.value)[1]);
                        self.watch(Key::Value(flag));
                        if self.out.value(flag).truth() == Some(true) {
                            end = End::Discard;
                        }
                    }
                    self.apply_map(root, f)
                }
                Some(Adapter::Parts(_)) => continue,
                Some(Adapter::File(_)) => {
                    self.effect(Obs::External);
                    self.effect(Obs::Raise);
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
                        pending.extend(children.iter().map(|&s| (s, end)));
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
            Adapter::Generator(_) | Adapter::File(_) | Adapter::Parts(_) => {
                unreachable!("separate function binding")
            }
            Adapter::Map(_) => {
                self.write(Place::Callback(site), &args[0]);
                for (i, lane) in args[2..].iter().enumerate() {
                    self.write(Place::Lane(site, i as u32), lane);
                }
                self.effect(Obs::Allocate(site));
                return Fact::object(Kind::Iterator, site);
            }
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
                Adapter::Parts(_) => return Some(S::Fixed(Kind::Implicit(I::ListIterator))),
                Adapter::File(kind) => return Some(S::Fixed(Kind::Implicit(I::Stream(*kind)))),
                Adapter::Generator(_) => return Some(S::Fixed(Kind::Implicit(I::Generator))),
                Adapter::Zip(_) => Builtin::Zip,
                Adapter::Map(_) => Builtin::Map,
                Adapter::Enumerate => Builtin::Enumerate,
            })));
        }
        let source = self.read(Place::IteratorSource(root));
        let fixed = match source.kind()? {
            Kind::Bytes => I::BytesIterator,
            Kind::List
            | Kind::Argv
            | Kind::Handle(
                imre_ir::native::Handle::Children(_) | imre_ir::native::Handle::Items(_),
            ) => I::ListIterator,
            Kind::Tuple(_) | Kind::Handle(imre_ir::native::Handle::Names) => I::TupleIterator,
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
