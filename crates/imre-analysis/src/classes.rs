//! Class identity is a value-flow property. Construct the lookup order
//! only once all evaluated bases have a single concrete target. Methods
//! bind the most derived receiver irrespective of their defining class.

use crate::{Analysis, Fact, Kind, Place};
use imre_ir::{Builtin, Class, Program, Symbol};

#[derive(Clone, Debug, Default)]
pub struct Hierarchy {
    orders: Vec<Box<[Class]>>,
}

impl Hierarchy {
    pub(crate) fn new(p: &Program) -> Self {
        Self {
            orders: vec![Box::default(); p.classes.len()],
        }
    }

    /// An empty result means there is no successful definition in this
    /// revision. The implicit object root supplies no user-defined slots.
    pub fn order(&self, c: Class) -> &[Class] {
        &self.orders[c.index()]
    }

    pub(crate) fn define(&mut self, c: Class, bases: &[Fact]) -> Result<(), &'static str> {
        let mut parents = Vec::with_capacity(bases.len());
        for (i, base) in bases.iter().enumerate() {
            match base.kind() {
                Some(Kind::Class(parent)) if parent != c && !self.order(parent).is_empty() => {
                    parents.push(parent)
                }
                // object is already last in every source MRO. An explicit
                // occurrence cannot precede another parent or be repeated.
                Some(Kind::Native(Builtin::Object)) if i + 1 == bases.len() => (),
                Some(Kind::Native(Builtin::Object)) => {
                    return Err("inconsistent base order for object");
                }
                _ => return Err("unresolved or non-unique base class"),
            }
        }
        // Operand facts only grow. If they are still singletons the first
        // linearization is valid. Check the operands even on cache hits.
        if !self.order(c).is_empty() {
            return Ok(());
        }
        let mut order = vec![c];
        match parents.as_slice() {
            [] => (),
            [base] => order.extend_from_slice(self.order(*base)),
            _ => {
                let mut sequences: Vec<_> = parents
                    .iter()
                    .map(|&base| self.order(base).to_vec())
                    .collect();
                sequences.push(parents);
                let ancestors =
                    ty_python_algorithms::mro::c3_merge(sequences, std::convert::identity)
                        .ok_or("inconsistent method resolution order or duplicate base")?;
                order.extend(ancestors);
            }
        }
        self.orders[c.index()] = order.into_boxed_slice();
        Ok(())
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
