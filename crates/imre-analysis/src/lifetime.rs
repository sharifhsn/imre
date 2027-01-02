//! Ownership evidence for a converged program. Do not infer lifetimes from
//! a selected ABI. A native helper can borrow an object even when it writes
//! through it. Storing its address is a distinct observation.
use crate::{Analysis, Fact, Kind, Observation, Place, Site};
use imre_ir::{Body, Func, Program};
use std::collections::BTreeMap;

/// Retain separate reasons to avoid conflating mutation with retention.
/// A loop can execute a definition repeatedly. A previous result must
/// never survive in a join, heap object or resumption when the slot resets.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Exposure {
    pub returned: bool,
    pub stored: bool,
    pub carried: bool,
    pub identity: bool,
    pub unknown: bool,
    pub borrowed: bool,
    /// Replacing an element does not require moving or resizing storage.
    pub resized: bool,
    /// The call whose activation can own this fresh result.
    pub destination: Option<Site>,
}

impl Exposure {
    pub fn frame_local(self) -> bool {
        !self.returned && !self.stored && !self.carried && !self.identity && !self.unknown
    }
}

impl Analysis {
    /// May-alias query for the converged graph. A precision limit on
    /// specialization alternatives must not disable all lifetime proofs.
    /// If a nominal receiver set widened, every allocation of the same
    /// concrete classes is a conservative superset. The constructor index
    /// is built from local allocation effects before exposure analysis.
    ///
    /// Never use this as proof of a unique allocation, freshness, a
    /// must-alias, or a callable target. An absent/incomplete index, a
    /// method retaining another object, or an open kind stays unknown.
    pub(crate) fn possible_origins<'a>(
        &self,
        fact: &'a Fact,
    ) -> Option<std::borrow::Cow<'a, [Site]>> {
        use std::borrow::Cow;
        if let Some(sites) = fact.sites.as_slice() {
            return Some(Cow::Borrowed(sites));
        }
        let mut roots = Vec::new();
        for &kind in fact.kinds.as_slice()? {
            match kind {
                Kind::Record(c) => roots.extend(self.constructors.get(&c)?.keys().copied()),
                Kind::None => {}
                _ => return None,
            }
        }
        if roots.is_empty() {
            return None;
        }
        roots.sort_unstable();
        roots.dedup();
        Some(Cow::Owned(roots))
    }

    fn may_refer_to(&self, fact: &Fact, root: Site) -> bool {
        if let Some(sites) = fact.sites.as_slice() {
            return sites.contains(&root);
        }
        self.possible_origins(fact)
            .is_none_or(|sites| sites.contains(&root))
    }

    /// Transfer a freshly allocated iterator to a consuming frame. The
    /// caller must pass the allocation itself through iter(), with no
    /// intermediate helper return, assignment, join or other user. A
    /// generator returned by identity(existing) is a borrow.
    pub fn owned_input_cursor(&self, p: &Program, f: Func) -> Option<imre_ir::Value> {
        use crate::Adapter;
        use imre_ir::Op;
        let body = &p.function(f).body;
        let [input] = *body.params(Body::ENTRY) else {
            return None;
        };
        if !body.consumes_cursor() || !body.is_generator() {
            return None;
        }
        let frame = self.frame(f);
        let root = frame.fact(input).sites.only()?;
        if !matches!(self.adapters.get(&root), Some(Adapter::Generator(_)))
            || frame.suspensions.iter().any(|s| !s.saved.contains(&input))
        {
            return None;
        }
        let caller = &p.function(root.function).body;
        let producer = root.value;
        if caller.op(producer) != Op::Call {
            return None;
        }
        let graph = imre_ir::verify_body(caller).ok()?;
        let iter = graph.sole_user(producer)?;
        if caller.op(iter) != Op::Iter {
            return None;
        }
        let create = graph.sole_user(iter)?;
        if caller.op(create) != Op::Call
            || !matches!(caller.args(create), [_,cursor] if *cursor==iter)
            || self.adapters.get(&Site::new(root.function, create)) != Some(&Adapter::Generator(f))
        {
            return None;
        }
        Some(input)
    }
}

pub(super) fn summarize(p: &Program, a: &Analysis) -> Result<BTreeMap<Site, Exposure>, String> {
    let mut result = BTreeMap::<Site, Exposure>::new();
    let mut opaque = !a.issues.is_empty();
    // The same site set flows through SSA, calls and abstract memory. Any
    // loss of alias precision on a retention path invalidates this proof.
    let mut expose = |fact: &Fact, update: &dyn Fn(Site, &mut Exposure)| {
        if let Some(sites) = a.possible_origins(fact) {
            for &s in sites.iter() {
                update(s, result.entry(s).or_default());
            }
        } else {
            opaque = true;
        }
    };
    for (i, f) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let function = Func::at(i);
        let body = &p.function(function).body;
        expose(&f.result, &|_, x| x.returned = true);
        // An initial argument is retained until the first resume. Later
        // points carry exactly the roots in the verified live set, even
        // when the only use is through an exceptional continuation.
        if body.is_generator() {
            for &v in body
                .params(Body::ENTRY)
                .iter()
                .chain(f.suspensions.iter().flat_map(|point| &point.saved))
            {
                expose(f.fact(v), &|_, x| {
                    x.carried = true;
                    x.stored = true;
                });
            }
        }
        for b in body.blocks().filter(|&b| f.live(b)) {
            for &v in body.params(b) {
                expose(f.fact(v), &|s, x| {
                    if s.function != function {
                        x.borrowed = true;
                    }
                    // A join in a callee cannot renew the caller's own site.
                    // A recursive entry is different. It may carry a previous
                    // instance of the site into a new activation.
                    else if b != Body::ENTRY || function != Program::ENTRY {
                        x.carried = true;
                    }
                });
            }
            for &v in body.ops(b) {
                let fact = f.fact(v);
                if fact.sites.only() == Some(Site::new(function, v)) {
                    expose(fact, &|_, _| {});
                }
            }
        }
    }
    for (&place, value) in &a.memory {
        if !matches!(place, Place::Length(_)) {
            expose(value, &|_, x| x.stored = true);
        }
    }
    for f in &a.frames {
        for &effect in &f.effects {
            match effect {
                Observation::Write(Place::Length(s)) | Observation::Delete(Place::Length(s)) => {
                    result.entry(s).or_default().resized = true
                }
                Observation::Identity(s) => result.entry(s).or_default().identity = true,
                Observation::Escape(s) => result.entry(s).or_default().stored = true,
                Observation::DynamicRead(s) | Observation::DynamicWrite(s) => {
                    result.entry(s).or_default().unknown = true
                }
                Observation::Opaque => opaque = true,
                _ => (),
            }
        }
    }
    for (&site, exp) in &mut result {
        exp.unknown |= opaque
            || !matches!(
                a.value(site).kind(),
                Some(
                    Kind::Record(_)
                        | Kind::Object
                        | Kind::Iterator
                        | Kind::DictView(_)
                        | Kind::List
                        | Kind::Set
                        | Kind::Dict
                        | Kind::Tuple(_)
                        | Kind::Range
                )
            );
    }
    if !opaque {
        destinations(p, a, &mut result)?;
    }
    Ok(result)
}

/// Prove a caller may lend storage to an allocation returned by a helper.
/// A site ID alone does not distinguish loop iterations. The current call
/// must dominate *every* reference in the caller, including block arguments.
/// An alias surviving a back edge would require a parameter outside that
/// dominance region or an external store. Both invalidate the proof.
fn destinations(
    p: &Program,
    a: &Analysis,
    exposure: &mut BTreeMap<Site, Exposure>,
) -> Result<(), String> {
    let mut incoming = vec![Vec::new(); p.functions.len()];
    let mut returned = BTreeMap::<Site, Vec<Func>>::new();
    for (i, frame) in a.frames.iter().enumerate().filter(|(_, f)| f.reachable()) {
        let function = Func::at(i);
        let Some(roots) = a.possible_origins(&frame.result) else {
            return Ok(());
        };
        for &s in roots.iter() {
            returned.entry(s).or_default().push(function);
        }
        for (&value, calls) in &frame.calls {
            for c in calls {
                incoming[c.callee.index()].push((
                    Site::new(function, value),
                    calls.len() == 1 && matches!(c.target, Kind::Function(_) | Kind::Method(..)),
                ));
            }
        }
    }
    let mut graphs = BTreeMap::new();
    for (&root, x) in exposure.iter_mut() {
        if !x.returned || x.stored || x.unknown || x.identity {
            continue;
        }
        let producer = root.function;
        let Some(group) = a.calls.component(producer) else {
            continue;
        };
        if a.calls.order[group.index()].recursive
            || returned.get(&root).map(Vec::as_slice) != Some(&[producer][..])
            || p.function(producer).body.is_generator()
            || a.frame(producer).result.sites.only() != Some(root)
        {
            continue;
        }
        let [(call, true)] = incoming[producer.index()].as_slice() else {
            continue;
        };
        if a.value(*call).sites.only() != Some(root)
            || a.value(*call).kind() != a.value(root).kind()
        {
            continue;
        }
        let code = &p.function(producer).body;
        if !code.ops(Body::ENTRY).contains(&root.value)
            || code.edges().any(|e| code.target(e) == Body::ENTRY)
        {
            continue;
        }
        let owner = &p.function(call.function).body;
        let frame = a.frame(call.function);
        let graph = match graphs.entry(call.function) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(imre_ir::verify_body(owner)?),
        };
        if owner.values().all(|v| {
            v == call.value
                || !a.may_refer_to(frame.fact(v), root)
                || graph.available_before(call.value, v)
        }) {
            x.destination = Some(*call)
        }
    }
    Ok(())
}
