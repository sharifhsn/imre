//! Definite presence at every possible observation. The complement is
//! easier to propagate: a slot remains at risk if *any* incoming path can
//! leave it absent. A successful write removes the slot on the normal edge.
//! Facts are scoped to a revision with resolved calls and effects.
use crate::{Analysis, Frame, Input, Kind, Observation, Place};
use imre_ir::{Body, Class, Func, Op, Program, Term, Unwind, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

type Slots = BTreeSet<Place>;

pub(super) fn summarize(p: &Program, a: &Analysis) -> Slots {
    let effects = &a.frame(Program::ENTRY).effects;
    if !a.issues.is_empty()
        || effects.iter().any(|e| {
            matches!(
                e,
                Observation::Opaque | Observation::DynamicRead(_) | Observation::DynamicWrite(_)
            )
        })
    {
        return Slots::new();
    }
    let mut module = Slots::new();
    let mut classes = BTreeMap::<Class, Slots>::new();
    for &place in a.memory.keys() {
        if effects.contains(&Observation::Delete(place)) {
            continue;
        }
        match place {
            Place::Global(file, _) if file == p.function(Program::ENTRY).file => {
                module.insert(place);
            }
            Place::Default(f, _) if p.function(f).file == p.function(Program::ENTRY).file => {
                module.insert(place);
            }
            Place::Field(c, _) => {
                classes.entry(c).or_default().insert(place);
            }
            _ => {}
        }
    }
    let mut proof = Proof {
        p,
        a,
        results: BTreeMap::new(),
    };
    let global = proof.walk(Program::ENTRY, None, &module);
    // A binding that was never read also needs no readiness bit.
    module.retain(|s| !global.observed.contains(s));

    // Every instance in this language subset comes from a class call.
    // Require positive evidence at *each* live allocation. A new allocation
    // primitive must participate here before it can use compact fields.
    let mut constructors = BTreeMap::new();
    for &effect in effects {
        let Observation::Allocate(site) = effect else {
            continue;
        };
        let Some(kinds) = a.value(site).kinds.as_slice() else {
            return module;
        };
        for &kind in kinds {
            let Kind::Record(c) = kind else { continue };
            let frame = a.frame(site.function);
            let body = &p.function(site.function).body;
            let target = frame
                .calls
                .get(&site.value)
                .and_then(|calls| match &calls[..] {
                    [call]
                        if kinds.len() == 1
                            && matches!(body.op(site.value), Op::Call | Op::CallNamed(_))
                            && frame.fact(body.args(site.value)[0]).kind()
                                == Some(Kind::Class(c))
                            && call.inputs.first() == Some(&Input::Instance) =>
                    {
                        Some(call.callee)
                    }
                    _ => None,
                });
            constructors
                .entry(c)
                .or_insert_with(BTreeSet::new)
                .insert(target);
        }
    }
    // Distinct versions can see different argument facts and take
    // different paths. A class has one layout. Intersect guarantees
    // across every reachable implementation and reject unknown entries.
    for (class, targets) in constructors {
        let Some(slots) = classes.get(&class) else {
            continue;
        };
        if targets.contains(&None) {
            continue;
        }
        let mut safe = slots.clone();
        for init in targets.into_iter().flatten() {
            let summary = proof.receiver(init, 0, class, slots);
            safe.retain(|s| !summary.observed.contains(s) && !summary.unwritten.contains(s));
        }
        module.extend(safe);
    }
    module
}

#[derive(Default, Clone)]
struct Summary {
    /// Potentially read or published before the initial store.
    observed: Slots,
    /// Potentially still absent on at least one normal return.
    unwritten: Slots,
}
struct Proof<'p> {
    p: &'p Program,
    a: &'p Analysis,
    results: BTreeMap<(Func, usize, Class), Summary>,
}

impl Proof<'_> {
    fn receiver(&mut self, f: Func, index: usize, c: Class, slots: &Slots) -> Summary {
        let key = (f, index, c);
        if let Some(found) = self.results.get(&key) {
            return found.clone();
        }
        // Recursive re-entry must not bootstrap a guarantee.
        let opaque = Summary {
            observed: slots.clone(),
            unwritten: slots.clone(),
        };
        self.results.insert(key, opaque.clone());
        let body = &self.p.function(f).body;
        let Some(&param) = body.params(Body::ENTRY).get(index) else {
            return opaque;
        };
        if self.a.frame(f).fact(param).kind() != Some(Kind::Record(c)) {
            return opaque;
        }
        let result = self.walk(f, Some((param, c)), slots);
        self.results.insert(key, result.clone());
        result
    }

    fn walk(&mut self, f: Func, receiver: Option<(Value, Class)>, slots: &Slots) -> Summary {
        let body = &self.p.function(f).body;
        let frame = self.a.frame(f);
        let aliases = receiver.map(|(param, _)| aliases(body, frame, param, self.a));
        let mut out = Summary::default();
        let mut incoming = vec![Slots::new(); body.blocks().len()];
        let mut queue = VecDeque::from([Body::ENTRY]);
        incoming[Body::ENTRY.index()] = slots.clone();
        while let Some(b) = queue.pop_front() {
            let mut remaining = incoming[b.index()].clone();
            let mut edge = |e, prior: &Slots| {
                if !frame.taken(e) {
                    return;
                }
                let to = body.target(e);
                let entry = &mut incoming[to.index()];
                let prev = entry.len();
                entry.extend(prior);
                if prev != entry.len() {
                    queue.push_back(to);
                }
            };
            for &v in body.ops(b) {
                if remaining.is_empty() {
                    break;
                }
                if let Unwind::Handler(err) = body.inst(v).unwind {
                    edge(err, &remaining);
                }
                if let (Some((_, class)), Some(alias)) = (receiver, &aliases) {
                    let use_site = Use {
                        body,
                        frame,
                        v,
                        alias,
                        class,
                    };
                    self.observe_receiver(&use_site, slots, &mut remaining, &mut out.observed);
                } else {
                    self.observe_binding(body, frame, v, &mut remaining, &mut out.observed);
                }
            }
            let term = body.term(b);
            if let Some(alias) = &aliases
                && let Some(v) = term.operand()
                && alias[v.index()].possible()
            {
                out.observed.extend(&remaining);
            }
            if matches!(term, Term::Return(_)) {
                out.unwritten.extend(&remaining);
            }
            for next in term.edges() {
                edge(next, &remaining);
            }
        }
        out
    }

    fn observe_binding(
        &self,
        body: &Body,
        frame: &Frame,
        v: Value,
        remaining: &mut Slots,
        observed: &mut Slots,
    ) {
        match body.op(v) {
            Op::StoreGlobal(n) => {
                remaining.remove(&Place::Global(self.p.function(Program::ENTRY).file, n));
            }
            Op::LoadGlobal(n) => {
                let key = Place::Global(self.p.function(Program::ENTRY).file, n);
                if remaining.contains(&key) {
                    observed.insert(key);
                }
            }
            Op::Get(n) | Op::From(n) => {
                if let Some(Kind::Module(m)) = frame.fact(body.args(v)[0]).kind()
                    && let Some(unit) = self.p.modules.get(&m)
                {
                    let slot = Place::Global(unit.file, n);
                    if remaining.contains(&slot) {
                        observed.insert(slot);
                    }
                }
            }
            Op::Function(f) => {
                for &n in &self.p.function(f).defaults {
                    remaining.remove(&Place::Default(f, n));
                }
            }
            _ => {}
        }
        // A callee may read its defaults at binding and globals transitively.
        // Callee writes alone do not prove that any path initializes a slot.
        for call in frame.calls.get(&v).into_iter().flatten() {
            for input in &call.inputs {
                if let Input::Default(n) = *input {
                    let key = Place::Default(self.p.versions.definition(call.callee), n);
                    if remaining.contains(&key) {
                        observed.insert(key);
                    }
                }
            }
        }
        // A callback can observe globals without being a direct call
        // operand. Handle consumption here, including next through zip.
        for target in frame.executions(self.p, v) {
            for &effect in &self.a.frame(target).effects {
                if let Observation::Read(place) = effect
                    && remaining.contains(&place)
                {
                    observed.insert(place);
                }
            }
        }
    }

    fn observe_receiver(
        &mut self,
        site: &Use<'_>,
        slots: &Slots,
        remaining: &mut Slots,
        observed: &mut Slots,
    ) {
        let &Use {
            body,
            frame,
            v,
            alias,
            class,
        } = site;
        let args = body.args(v);
        let mut uses = args
            .iter()
            .enumerate()
            .filter(|&(_, &a)| alias[a.index()].possible());
        let Some((i, &arg)) = uses.next() else { return };
        // Only one path by which this unpublished reference can enter a
        // helper. Once stored externally or passed more than once it could
        // also be read through a different alias.
        if uses.next().is_some() {
            observed.extend(&*remaining);
            return;
        }
        let definite = alias[arg.index()] == Alias::THIS;
        match body.op(v) {
            Op::ReadLocal(_) => {}
            Op::Set(n) if i == 0 && frame.fact(arg).kind() == Some(Kind::Record(class)) => {
                if definite {
                    remaining.remove(&Place::Field(class, n));
                }
            }
            Op::Get(n) if frame.fact(arg).kind() == Some(Kind::Record(class)) => {
                let place = Place::Field(class, n);
                if remaining.contains(&place) {
                    observed.insert(place);
                }
            }
            Op::Call | Op::CallNamed(_) => {
                let Some([call]) = frame.calls.get(&v).map(Vec::as_slice) else {
                    observed.extend(&*remaining);
                    return;
                };
                // Generator creation publishes the input to a suspended
                // frame. A write in its body has not happened yet.
                if self.p.function(call.callee).body.is_generator() {
                    observed.extend(&*remaining);
                    return;
                }
                let input = match (i, frame.fact(arg).kind()) {
                    (0, Some(Kind::Method(f, _)))
                        if f == self.p.versions.definition(call.callee) =>
                    {
                        Input::Receiver
                    }
                    (1.., Some(Kind::Record(c))) if c == class => Input::Value(arg),
                    _ => {
                        observed.extend(&*remaining);
                        return;
                    }
                };
                let Some(index) = call.inputs.iter().position(|&value| value == input) else {
                    observed.extend(&*remaining);
                    return;
                };
                let summary = self.receiver(call.callee, index, class, slots);
                observed.extend(remaining.intersection(&summary.observed).copied());
                if definite {
                    remaining.retain(|s| summary.unwritten.contains(s));
                }
            }
            _ => {
                observed.extend(&*remaining);
            }
        }
    }
}

struct Use<'a> {
    body: &'a Body,
    frame: &'a Frame,
    v: Value,
    alias: &'a [Alias],
    class: Class,
}

/// Two independent bits: may be this receiver, may be something else.
/// Joining on a loop does not convert repeated allocation sites to identity.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Alias(u8);
impl Alias {
    const THIS: Self = Self(1);
    const OTHER: Self = Self(2);
    fn possible(self) -> bool {
        self.0 & 1 != 0
    }
    fn join(&mut self, other: Self) -> bool {
        let old = *self;
        self.0 |= other.0;
        old != *self
    }
}

/// Only SSA copies and bound method formation may forward the unpublished
/// object. Every other use must be discharged by the observation transfer.
fn aliases(body: &Body, frame: &Frame, param: Value, a: &Analysis) -> Vec<Alias> {
    let mut values = vec![Alias::default(); body.values().len()];
    let mut users = vec![vec![]; values.len()];
    for &v in body.params(Body::ENTRY) {
        values[v.index()] = if v == param {
            Alias::THIS
        } else {
            Alias::OTHER
        };
    }
    for block in body.blocks().filter(|&b| frame.live(b)) {
        for &v in body.ops(block) {
            let args = body.args(v);
            let forward = match body.op(v) {
                Op::ReadLocal(_) => true,
                Op::Get(n) if matches!(frame.fact(v).kind(), Some(Kind::Method(..))) => {
                    // A method stored in an instance field may carry some
                    // other receiver, even if the function ID is the same.
                    matches!(frame.fact(args[0]).kind(),Some(Kind::Record(c)) if !a.memory.contains_key(&Place::Field(c,n)))
                }
                _ => false,
            };
            if forward {
                users[args[0].index()].push(v)
            } else {
                values[v.index()] = Alias::OTHER
            }
        }
    }
    for e in body.edges().filter(|&edge| frame.taken(edge)) {
        for (&d, &src) in body.params(body.target(e)).iter().zip(body.inputs(e)) {
            users[src.index()].push(d);
        }
    }
    let mut queue: VecDeque<_> = body.values().filter(|v| values[v.index()].0 != 0).collect();
    while let Some(v) = queue.pop_front() {
        let input = values[v.index()];
        for &user in &users[v.index()] {
            if values[user.index()].join(input) {
                queue.push_back(user);
            }
        }
    }
    values
}

/// A read through a block argument is a read of the same private
/// receiver only if every live predecessor supplies that receiver.
/// Keep "may alias" and "must alias" separate for partial joins.
pub(super) fn receiver_copies(a: &Analysis, body: &Body, frame: &Frame, param: Value) -> Vec<bool> {
    aliases(body, frame, param, a)
        .into_iter()
        .map(|x| x == Alias::THIS)
        .collect()
}
