//! A property is a value. Editing one of its accessors creates a new
//! definition and preserves the other functions with their environments.
//! IDs are local to one solve, like the heap sites they identify.

use crate::{Analysis, Frame, Kind, Place, Resolution, Site};
use imre_ir::{Accessor, BlockId, Class, Program, Symbol};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Property(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertySource {
    Empty,
    Argument(u32),
    Previous(Property),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyMember {
    Accessor(Accessor),
    Edit(Accessor),
    Name,
    Owner,
}

impl PropertyMember {
    pub fn resolve(kind: Kind, name: &str) -> Option<Self> {
        match kind {
            Kind::Property(_) => {
                if name == "__name__" {
                    return Some(Self::Name);
                }
                for field in Accessor::ALL {
                    if name == field.field() {
                        return Some(Self::Accessor(field));
                    }
                    if name == field.editor() {
                        return Some(Self::Edit(field));
                    }
                }
                None
            }
            Kind::PropertyEditor(..) if name == "__self__" => Some(Self::Owner),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PropertyInfo {
    pub site: Site,
    pub sources: [PropertySource; 3],
    pub unique: bool,
    block: BlockId,
    // A copy inherits the last explicit publication, not an inferred
    // getter name. Each child has its own subsequent publication history.
    names: BTreeSet<Symbol>,
    observed: bool,
}

impl PropertyInfo {
    pub fn parent(&self) -> Option<Property> {
        self.sources.iter().find_map(|s| match s {
            PropertySource::Previous(old) => Some(*old),
            _ => None,
        })
    }

    pub fn tracks_name(&self) -> bool {
        self.observed && !self.names.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = Symbol> + '_ {
        self.names.iter().copied()
    }
}

impl Property {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default, Clone)]
pub struct Properties {
    rows: Vec<PropertyInfo>,
    sites: BTreeMap<Site, Property>,
}

impl Properties {
    pub fn info(&self, id: Property) -> &PropertyInfo {
        &self.rows[id.0 as usize]
    }

    pub(crate) fn intern(
        &mut self,
        site: Site,
        block: BlockId,
        sources: [PropertySource; 3],
    ) -> Option<Property> {
        if let Some(&id) = self.sites.get(&site) {
            return (self.info(id).sources == sources).then_some(id);
        }
        let id = Property(self.rows.len().try_into().expect("property count"));
        self.rows.push(PropertyInfo {
            site,
            block,
            sources,
            unique: false,
            names: BTreeSet::new(),
            observed: false,
        });
        self.sites.insert(site, id);
        Some(id)
    }

    pub(crate) fn publish(&mut self, id: Property, name: Symbol) {
        self.rows[id.index()].names.insert(name);
    }

    pub(crate) fn observe(&mut self, id: Property) {
        self.rows[id.index()].observed = true;
    }

    pub fn iter(&self) -> impl Iterator<Item = (Property, &PropertyInfo)> {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, row)| (Property(i as u32), row))
    }

    pub(crate) fn finish(&mut self, frames: &[Frame]) {
        // Sources must have been interned before their children. Backward
        // demand, then forward possible names, each needs just one pass.
        for i in (0..self.rows.len()).rev() {
            if self.rows[i].observed
                && let Some(old) = self.rows[i].parent()
            {
                debug_assert!(old.index() < i);
                self.observe(old);
            }
        }
        for i in 0..self.rows.len() {
            let (prefix, rest) = self.rows.split_at_mut(i);
            let row = &mut rest[0];
            row.unique = frames[row.site.function.index()].single_visit(row.block);
            if row.observed
                && let Some(old) = row.parent()
            {
                row.names.extend(prefix[old.index()].names());
            }
        }
    }
}

impl Analysis {
    /// Only bypass the instance dictionary when the effective descriptor
    /// is guaranteed to be present. Verify again after expanding its call.
    pub fn property(&self, p: &Program, c: Class, n: Symbol) -> Option<(Place, Property)> {
        let Resolution::Fixed(slot) = self.special(p, c, p.name(n)) else {
            return None;
        };
        let Kind::Property(id) = self.memory.get(&slot)?.kind()? else {
            return None;
        };
        Some((slot, id))
    }

    pub fn getter_name<'p>(&self, p: &'p Program, id: Property) -> Result<Option<&'p str>, String> {
        Ok(match self.slot(Place::Accessor(id, Accessor::Get)).kind() {
            Some(Kind::Function(f)) => p.name(p.function(f).name).rsplit('.').next(),
            Some(Kind::None) => None,
            _ => return Err("property getter has an unstable name".into()),
        })
    }
}
