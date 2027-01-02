//! Class identity is a value-flow property. Construct the lookup order
//! only once all evaluated bases have a single concrete target. Methods
//! bind the most derived receiver irrespective of their defining class.

use crate::{Analysis, Fact, Input, Kind, Observation, Place, Site};
use imre_ir::{Builtin, Class, Func, Op, Program, Symbol};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Hierarchy {
    orders: Vec<Box<[Class]>>,
    // Extra ancestry is needed only for a class with a native base.
    native: BTreeMap<Class, Box<[Kind]>>,
}

impl Hierarchy {
    pub(crate) fn new(p: &Program) -> Self {
        Self {
            orders: vec![Box::default(); p.classes.len()],
            native: BTreeMap::new(),
        }
    }

    /// An empty result means there is no successful definition in this
    /// revision. The implicit object root supplies no user-defined slots.
    pub fn order(&self, c: Class) -> &[Class] {
        &self.orders[c.index()]
    }

    fn lineage(&self, parent: Kind) -> Vec<Kind> {
        let object = Kind::Native(Builtin::Object);
        let mut items = match parent {
            Kind::Class(c) => {
                if let Some(mixed) = self.native.get(&c) {
                    return mixed.to_vec();
                }
                self.order(c)
                    .iter()
                    .copied()
                    .map(Kind::Class)
                    .collect::<Vec<_>>()
            }
            Kind::Native(Builtin::Error(e)) => e
                .lineage()
                .into_iter()
                .map(|k| Kind::Native(Builtin::Error(k)))
                .collect(),
            k if k == object => Vec::new(),
            _ => unreachable!("base validated before linearization"),
        };
        items.push(object);
        items
    }

    pub(crate) fn define(&mut self, c: Class, bases: &[Fact]) -> Result<(), &'static str> {
        let mut parents = Vec::with_capacity(bases.len());
        for (i, base) in bases.iter().enumerate() {
            match base.kind() {
                Some(k @ Kind::Class(parent)) if parent != c && !self.order(parent).is_empty() => {
                    parents.push(k)
                }
                Some(k @ Kind::Native(Builtin::Error(_))) => parents.push(k),
                Some(Kind::Native(Builtin::Object)) if i + 1 == bases.len() => (),
                Some(Kind::Native(Builtin::Object)) => {
                    return Err("inconsistent base order for object");
                }
                _ => return Err("unresolved or non-unique base class"),
            }
        }
        // Operand facts only grow. Revalidate the singletons on a cache hit.
        if !self.order(c).is_empty() {
            return Ok(());
        }
        let mut ordinary = vec![c];
        if parents.is_empty() {
            self.orders[c.index()] = ordinary.into_boxed_slice();
            return Ok(());
        }
        if let [Kind::Class(parent)] = parents.as_slice()
            && !self.native.contains_key(parent)
        {
            ordinary.extend_from_slice(self.order(*parent));
            self.orders[c.index()] = ordinary.into_boxed_slice();
            return Ok(());
        }
        let mut order = vec![Kind::Class(c)];
        if let [parent] = parents.as_slice() {
            order.extend(self.lineage(*parent));
        } else {
            let mut sequences = parents.iter().map(|&k| self.lineage(k)).collect::<Vec<_>>();
            sequences.push(parents);
            order.extend(
                ty_python_algorithms::mro::c3_merge(sequences, std::convert::identity)
                    .ok_or("inconsistent method resolution order or duplicate base")?,
            );
        }
        // A valid lookup order does not imply compatible storage.
        let mut solid = None;
        for &item in &order[1..] {
            match item {
                Kind::Class(parent) => ordinary.push(parent),
                Kind::Native(Builtin::Error(e)) => {
                    let root = e.solid_base();
                    if root != imre_ir::ErrorClass::BaseException {
                        if solid
                            .is_some_and(|s| s != imre_ir::ErrorClass::BaseException && s != root)
                        {
                            return Err("incompatible native instance layouts");
                        }
                        solid = Some(root);
                    } else {
                        solid.get_or_insert(root);
                    }
                }
                _ => (),
            }
        }
        if solid.is_some() {
            self.native.insert(c, order.into_boxed_slice());
        }
        self.orders[c.index()] = ordinary.into_boxed_slice();
        Ok(())
    }

    pub fn is_exception(&self, k: Kind) -> bool {
        matches!(k, Kind::Native(Builtin::Error(_)))
            || matches!(k,Kind::Class(c) if self.native.contains_key(&c))
    }

    pub fn exception_classes(&self) -> impl Iterator<Item = Kind> + '_ {
        imre_ir::ErrorClass::ALL
            .iter()
            .copied()
            .map(|e| Kind::Native(Builtin::Error(e)))
            .chain(self.native.keys().copied().map(Kind::Class))
    }

    /// A caught value has an exact class in this closed set. Include
    /// ordinary mixins for isinstance, validating except targets separately.
    pub fn exception_matches(&self, actual: Kind, base: Kind) -> bool {
        match (actual, base) {
            (Kind::Class(c), _) => self
                .native
                .get(&c)
                .is_some_and(|order| order.contains(&base)),
            (Kind::Native(Builtin::Error(e)), Kind::Native(Builtin::Error(b))) => e.is_a(b),
            (_, Kind::Native(Builtin::Object)) => true,
            _ => false,
        }
    }
}

impl Analysis {
    /// A declared, never-deleted member cuts off all lower priorities.
    /// Also visit possible shadows with no write yet so that a later
    /// publication or deletion will reactivate a dependent transfer.
    pub fn class_path(&self, p: &Program, c: Class, n: Symbol) -> Vec<Place> {
        let mut path = Vec::new();
        for &base in self.hierarchy.order(c) {
            let key = Place::ClassMember(base, n);
            path.push(key);
            if self.always_bound(p, key) {
                break;
            }
        }
        path
    }
    pub fn always_bound(&self, p: &Program, key: Place) -> bool {
        matches!(key,Place::ClassMember(c,n) if p.class(c).members.contains(&n)&& !self.deleted.contains(&key))
    }
}

/// Whether special-method dispatch can be omitted or statically bound.
/// A possible write may precede the operation, and a deletion may reveal
/// another implementation. Neither justifies a direct call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Absent,
    Fixed(Place),
    Guarded,
}

impl Analysis {
    pub fn special(&self, p: &Program, c: Class, spelling: &str) -> Resolution {
        let Some(n) = p.names.find(spelling) else {
            return Resolution::Absent;
        };
        for &base in self.hierarchy.order(c) {
            let key = Place::ClassMember(base, n);
            if self.memory.contains_key(&key) {
                return if self.always_bound(p, key) {
                    Resolution::Fixed(key)
                } else {
                    Resolution::Guarded
                };
            }
        }
        Resolution::Absent
    }

    /// Hooks are looked up on the type of the raw namespace value,
    /// before applying any descriptor binding or instance shadow.
    pub fn has_hook(&self, p: &Program, key: Place, spelling: &str) -> bool {
        self.memory.get(&key).is_some_and(|binding| {
            binding.kinds.as_slice().is_none_or(|tags| {
                tags.iter().any(|&k|
                matches!(k,Kind::Record(d) if self.special(p,d,spelling)!=Resolution::Absent)
            )
            })
        })
    }
}

impl Analysis {
    /// One source of truth for static protocol selection. The solver
    /// subscribes to every relevant class slot, including absent ones.
    pub fn protocol(&self, p: &Program, class: Class, op: imre_ir::Protocol) -> Resolution {
        if let Some(higher) = op.prerequisite()
            && self.special(p, class, higher) != Resolution::Absent
        {
            return Resolution::Guarded;
        }
        for &member in op.members() {
            let result = self.special(p, class, member);
            if result != Resolution::Absent {
                return result;
            }
        }
        Resolution::Absent
    }
}

/// Every instance in the current language subset comes from a class
/// call. Unknown allocation mechanisms cannot prove a unique constructor.
/// Inspect local effects once, including latent or unconsumed functions.
pub(super) type Constructors = BTreeMap<Class, BTreeMap<Site, Option<Func>>>;

pub(super) fn constructors(
    p: &Program,
    a: &Analysis,
    effects: &[BTreeSet<Observation>],
) -> Constructors {
    let mut all = Constructors::new();
    for &effect in effects.iter().flatten() {
        let Observation::Allocate(site) = effect else {
            continue;
        };
        let fact = a.value(site);
        let Some(kinds) = fact.kinds.as_slice() else {
            return Constructors::new();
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
                        if site.producer().is_none()
                            && kinds.len() == 1
                            && fact.sites.only() == Some(site)
                            && matches!(body.op(site.value), Op::Call | Op::CallNamed(_))
                            && frame.fact(body.args(site.value)[0]).kind()
                                == Some(Kind::Class(c))
                            && call.inputs.first() == Some(&Input::Instance) =>
                    {
                        Some(call.callee)
                    }
                    _ => None,
                });
            all.entry(c).or_default().insert(site, target);
        }
    }
    all
}
