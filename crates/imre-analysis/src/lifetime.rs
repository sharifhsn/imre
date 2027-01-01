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
}

impl Exposure {
    pub fn frame_local(self) -> bool {
        !self.returned && !self.stored && !self.carried && !self.identity && !self.unknown
    }
}

pub(super) fn summarize(p: &Program, a: &Analysis) -> BTreeMap<Site, Exposure> {
    let mut result = BTreeMap::<Site, Exposure>::new();
    let mut opaque = !a.issues.is_empty();
    // The same site set flows through SSA, calls and abstract memory. Any
    // loss of alias precision on a retention path invalidates this proof.
    let mut expose = |fact: &Fact, update: &dyn Fn(Site, &mut Exposure)| {
        if let Some(sites) = fact.sites.as_slice() {
            for &s in sites {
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
                if fact.sites.only() == Some(Site { function, value: v }) {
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
                Observation::Identity(s) => result.entry(s).or_default().identity = true,
                Observation::Escape(s) => result.entry(s).or_default().stored = true,
                Observation::DynamicRead(s) | Observation::DynamicWrite(s) => {
                    result.entry(s).or_default().unknown = true
                }
                Observation::Opaque | Observation::Suspend => opaque = true,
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
                        | Kind::Iterator
                        | Kind::List
                        | Kind::Set
                        | Kind::Dict
                        | Kind::Tuple(_)
                        | Kind::Range
                )
            );
    }
    result
}
