//! Prove a dynamic owner for an unbounded family of allocations.
//!
//! A recursive producer may return fresh nodes to its caller. Its outside
//! callers are separate lifetime boundaries, even when they invoke the
//! same implementation. Calling the producer never imports a node. The
//! only persistent links are from newly constructed nodes of this family.
//! Thus an inner owner cannot graft its shorter-lived nodes onto an older
//! graph. Ordinary functions may borrow the nodes and mutate scalar data.
//! No assumption about physical layout, tracing, or heap size is made here.
use crate::{Analysis, Fact, Group, Kind, Observation, Place, Resolution, Site};
use imre_ir::{Body, Class, Func, Op, Program, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRegion {
    pub class: Class,
    pub builders: Box<[Func]>,
    pub roots: Box<[Site]>,
    pub owners: Box<[Func]>,
    /// All edges carrying the lifetime argument, including recursive edges.
    pub calls: Box<[Site]>,
}

/// Inverse of the converged points-to relation. A tuple can transmit a
/// reference without having the same identity as the contained object.
/// Follow the aggregate transitively instead of forgiving tuple stores.
#[derive(Default)]
struct Retention {
    stores: BTreeMap<Site, Vec<Place>>,
    results: BTreeMap<Site, Vec<Func>>,
    params: BTreeMap<Site, Vec<Func>>,
    exposed: BTreeSet<Site>,
}

impl Retention {
    fn index(p: &Program, a: &Analysis) -> Option<Self> {
        let mut graph = Self::default();
        for (&slot, fact) in &a.memory {
            for &s in a.possible_origins(fact)?.iter() {
                graph.stores.entry(s).or_default().push(slot);
            }
        }
        for (i, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
            let f = Func::at(i);
            let body = &p.function(f).body;
            for &s in a.possible_origins(&frame.result)?.iter() {
                graph.results.entry(s).or_default().push(f);
            }
            for &v in body.params(Body::ENTRY) {
                for &s in a.possible_origins(frame.fact(v))?.iter() {
                    graph.params.entry(s).or_default().push(f);
                }
            }
            if body.is_generator() {
                for value in &frame.values {
                    graph
                        .exposed
                        .extend(a.possible_origins(value)?.iter().copied());
                }
            }
            for &effect in &frame.effects {
                match effect {
                    Observation::Escape(s) => {
                        graph.exposed.insert(s);
                    }
                    Observation::Opaque => return None,
                    _ => (),
                }
            }
        }
        Some(graph)
    }
}

impl Analysis {
    /// Run only for a complete revision with a recursive class allocation.
    pub fn record_regions(&self, p: &Program) -> Vec<RecordRegion> {
        if !self.issues.is_empty() {
            return Vec::new();
        }
        let mut graph = None;
        let mut once = BTreeMap::new();
        let mut regions = Vec::new();
        for (&class, sites) in &self.constructors {
            let Some(group) = sites
                .keys()
                .next()
                .and_then(|s| self.calls.component(s.function))
            else {
                continue;
            };
            if !self.calls.order[group.index()].recursive
                || sites.iter().any(|(s, init)| {
                    self.calls.component(s.function) != Some(group) || init.is_none()
                })
                || [
                    "__del__",
                    "__new__",
                    "__getattribute__",
                    "__setattr__",
                    "__delattr__",
                ]
                .iter()
                .any(|n| self.special(p, class, n) != Resolution::Absent)
            {
                continue;
            }
            let Some(retention) = graph
                .get_or_insert_with(|| Retention::index(p, self))
                .as_ref()
            else {
                break;
            };
            let query = Family {
                p,
                a: self,
                class,
                group,
                retention,
                roots: sites.keys().copied().collect(),
                inits: sites.values().copied().flatten().collect(),
            };
            if let Some(proof) = query.prove(&mut once) {
                regions.push(proof);
            }
        }
        regions
    }
}

struct Family<'a> {
    p: &'a Program,
    a: &'a Analysis,
    class: Class,
    group: Group,
    retention: &'a Retention,
    roots: BTreeSet<Site>,
    inits: BTreeSet<Func>,
}

impl Family<'_> {
    fn builds(&self, f: Func) -> bool {
        self.a.calls.component(f) == Some(self.group)
    }

    fn local_value(&self, value: &Fact) -> bool {
        value.kinds.as_slice().is_some_and(|kinds| {
            kinds
                .iter()
                .all(|&k| k == Kind::None || k == Kind::Record(self.class))
        }) && value.sites.as_slice().is_some_and(|sites| {
            sites.iter().all(|s| self.roots.contains(s))
                && (!value.kinds.contains(Kind::Record(self.class)) || !sites.is_empty())
        })
    }

    fn prove(self, once: &mut BTreeMap<Func, BTreeSet<Value>>) -> Option<RecordRegion> {
        let builders = &self.a.calls.order[self.group.index()].members;
        if builders.iter().any(|&f| {
            let result = &self.a.frame(f).result;
            self.p.function(f).body.is_generator()
                || !result.kinds.contains(Kind::Record(self.class))
                || !self.local_value(result)
        }) || self.builds(Program::ENTRY)
            || self.p.modules.values().any(|m| self.builds(m.init))
        {
            return None;
        }
        self.no_publication()?;
        let mut owners = BTreeSet::new();
        let mut calls = Vec::new();
        for (i, frame) in self
            .a
            .frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.reachable())
        {
            let f = Func::at(i);
            let body = &self.p.function(f).body;
            if frame
                .resumes
                .values()
                .flatten()
                .any(|&g| self.builds(g) || self.inits.contains(&g))
            {
                return None;
            }
            for (&v, targets) in &frame.calls {
                let site = Site::new(f, v);
                for target in targets {
                    if self.inits.contains(&target.callee) && !self.roots.contains(&site) {
                        return None; // includes a manual __init__ on an older receiver
                    }
                    if !self.builds(target.callee) {
                        continue;
                    }
                    if targets.len() != 1
                        || !matches!(target.target, Kind::Function(_) | Kind::Method(..))
                        || !matches!(body.op(v), Op::Call | Op::CallNamed(_))
                        || frame.fact(body.args(v)[0]).kind() != Some(target.target)
                    {
                        return None;
                    }
                    calls.push(site);
                    if self.builds(f) {
                        continue;
                    }
                    // One area per invocation. Do not accumulate discarded
                    // trees in a loop or across suspended activations.
                    let group = self.a.calls.component(f)?;
                    if body.is_generator() || self.a.calls.order[group.index()].recursive {
                        return None;
                    }
                    let bounded = once.entry(f).or_insert_with(|| {
                        let blocks = crate::frequency::once_per_call(body, frame);
                        body.blocks()
                            .filter(|b| blocks[b.index()])
                            .flat_map(|b| body.ops(b))
                            .copied()
                            .collect()
                    });
                    if !bounded.contains(&v) {
                        return None;
                    }
                    owners.insert(f);
                }
            }
        }
        if owners.is_empty() {
            return None;
        }
        Some(RecordRegion {
            class: self.class,
            builders: builders.clone().into(),
            roots: self.roots.into_iter().collect(),
            owners: owners.into_iter().collect(),
            calls: calls.into(),
        })
    }

    fn no_publication(&self) -> Option<()> {
        let mut seen = BTreeSet::new();
        let mut todo = Vec::from_iter(self.roots.iter().copied());
        let mut receivers = BTreeMap::new();
        let mut checked = BTreeSet::new();
        let graph = self.retention;
        while let Some(s) = todo.pop() {
            if !seen.insert(s) {
                continue;
            }
            let exposure = self.a.exposure.get(&s)?;
            if exposure.unknown
                || exposure.identity
                || graph.exposed.contains(&s)
                || graph
                    .results
                    .get(&s)
                    .into_iter()
                    .flatten()
                    .any(|&f| !self.builds(f))
                || graph
                    .params
                    .get(&s)
                    .into_iter()
                    .flatten()
                    .any(|&f| self.builds(f))
            {
                return None;
            }
            for &slot in graph.stores.get(&s).into_iter().flatten() {
                if !checked.insert(slot) {
                    continue;
                }
                match slot {
                    Place::Component(holder, _) | Place::Element(holder)
                        if holder.producer().is_none()
                            && self.p.function(holder.function).body.op(holder.value)
                                == Op::Tuple
                            && matches!(self.a.value(holder).kind(), Some(Kind::Tuple(_))) =>
                    {
                        todo.push(holder);
                    }
                    Place::Field(c, n)
                        if c == self.class && self.local_value(&self.a.memory[&slot]) =>
                    {
                        // Class-wide stores lose instance identity. Establish
                        // freshness independently from the SSA receiver.
                        let writes = self.a.field_writers.get(&slot)?;
                        if writes.is_empty() {
                            return None;
                        }
                        for &writer in writes {
                            let f = writer.function;
                            let body = &self.p.function(f).body;
                            if !self.inits.contains(&f) || body.op(writer.value) != Op::Set(n) {
                                return None;
                            }
                            let &param = body.params(Body::ENTRY).first()?;
                            let copies = receivers.entry(f).or_insert_with(|| {
                                crate::presence::receiver_copies(
                                    self.a,
                                    body,
                                    self.a.frame(f),
                                    param,
                                )
                            });
                            if !copies[body.args(writer.value)[0].index()] {
                                return None;
                            }
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(())
    }
}
