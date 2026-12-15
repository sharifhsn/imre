//! Python exposes the identity of decoded dictionary keys. Every object in one
//! input shares owners, including objects reached later through a deferred span.
use crate::StrOwner;
use crate::shared::Shared;
use allocator_api2::alloc::AllocError;
use smallvec::SmallVec;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Deref;

use super::{Error, Str};

type Owners = Shared<RefCell<HashSet<StrOwner>>>;

#[derive(Default)]
pub(super) struct KeyMemo(OnceCell<Owners>);

impl KeyMemo {
    fn owners(&self) -> Result<&Owners, AllocError> {
        if let Some(owners) = self.0.get() {
            return Ok(owners);
        }
        let fresh = Shared::try_new(RefCell::new(HashSet::new()))?;
        Ok(self.0.get_or_init(|| fresh))
    }

    pub(super) fn shared(&self) -> Result<Self, AllocError> {
        Ok(Self(OnceCell::from(self.owners()?.clone())))
    }

    pub(super) fn fields(&self, entries: Vec<(Str, usize)>) -> Result<ObjectFields, AllocError> {
        Ok(ObjectFields(Entries::Owned(
            entries,
            self.owners()?.clone(),
        )))
    }
}

type Fields = Vec<(Str, usize)>;

struct Packed {
    entries: OnceCell<Fields>,
    owners: Owners,
}

#[derive(Clone)]
enum Entries {
    Owned(Fields, Owners),
    Span(Shared<Packed>, std::ops::Range<usize>),
}

/// Open objects share one stack. Closing an object moves only its fields,
/// in source order, into a contiguous span in the completed arena.
pub(super) struct FieldArena {
    pub pending: Fields,
    pub(super) entries: Fields,
    packed: Shared<Packed>,
}

impl FieldArena {
    pub fn new(keys: &KeyMemo, reserve: usize) -> Result<Self, AllocError> {
        let mut entries = Vec::new();
        let _ = entries.try_reserve(reserve);
        Ok(Self {
            pending: Vec::new(),
            entries,
            packed: Shared::try_new(Packed {
                entries: OnceCell::new(),
                owners: keys.owners()?.clone(),
            })?,
        })
    }

    pub fn close(&mut self, start: usize) -> Result<ObjectFields, AllocError> {
        let first = self.entries.len();
        self.entries
            .try_reserve(self.pending.len() - start)
            .map_err(|_| AllocError)?;
        self.entries.extend(self.pending.drain(start..));
        Ok(self.span(first))
    }

    pub(super) fn span(&self, first: usize) -> ObjectFields {
        ObjectFields(Entries::Span(
            self.packed.clone(),
            first..self.entries.len(),
        ))
    }

    /// No view can read a span until the completed arena is installed.
    pub fn finish(self) {
        debug_assert!(self.pending.is_empty());
        assert!(self.packed.entries.set(self.entries).is_ok());
    }
}

#[derive(Clone)]
pub(in crate::objects::json) struct ObjectFields(Entries);

impl Deref for ObjectFields {
    type Target = [(Str, usize)];

    fn deref(&self) -> &Self::Target {
        match &self.0 {
            Entries::Owned(fields, _) => fields,
            Entries::Span(packed, span) => {
                &packed.entries.get().expect("completed JSON arena")[span.clone()]
            }
        }
    }
}

impl ObjectFields {
    /// Keep each key at its first position with the last value assigned to it.
    /// Small objects need no allocations. Index larger ones once instead of
    /// searching the source for each key while visiting the dictionary.
    pub(in crate::objects::json) fn unique_entries(
        &self,
    ) -> Result<SmallVec<[(&Str, usize); 8]>, Error> {
        let mut entries = SmallVec::<[(&Str, usize); 8]>::new();
        if self.len() <= entries.inline_size() {
            for (key, value) in self.iter() {
                if let Some((_, child)) = entries.iter_mut().find(|(name, _)| *name == key) {
                    *child = *value;
                } else {
                    entries.push((key, *value));
                }
            }
        } else {
            let mut positions = HashMap::new();
            for (key, value) in self.iter() {
                positions.try_reserve(1).map_err(|_| Error::allocation())?;
                let i = *positions.entry(key).or_insert(entries.len());
                if i == entries.len() {
                    entries.try_reserve(1).map_err(|_| Error::allocation())?;
                    entries.push((key, *value));
                } else {
                    entries[i].1 = *value;
                }
            }
        }
        Ok(entries)
    }

    fn owners(&self) -> &Owners {
        match &self.0 {
            Entries::Owned(_, owners) => owners,
            Entries::Span(packed, _) => &packed.owners,
        }
    }

    /// A later occurrence replaces this value in the decoded dictionary.
    pub(super) fn is_shadowed(&self, index: usize) -> bool {
        let key = &self[index].0;
        self[index + 1..].iter().any(|(name, _)| name == key)
    }

    pub(super) fn with_entries(&self, entries: Vec<(Str, usize)>) -> Self {
        // A snapshot retains key identities without pinning the old field arena.
        Self(Entries::Owned(entries, self.owners().clone()))
    }

    /// Field lookups can borrow their spelling; materialize an owner when a
    /// key escapes through iteration or conversion to a Python dictionary.
    pub(super) fn owner(&self, key: &Str) -> Result<StrOwner, Error> {
        let mut owners = self.owners().borrow_mut();
        if let Some(owner) = owners.get(key) {
            return Ok(owner.clone());
        }
        owners.try_reserve(1).map_err(|_| Error::allocation())?;
        let owner = crate::objects::text::try_owned_string(key.as_str())?;
        owners.insert(owner.clone());
        Ok(owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_shares_key_identity_without_retaining_the_arena() {
        let mut arena = FieldArena::new(&KeyMemo::default(), 3).unwrap();
        let key = Str::new("repeated key");
        arena.pending.extend([(key.clone(), 0), (key.clone(), 1)]);
        let child = arena.close(1).unwrap();
        arena.pending.push((key.clone(), 2));
        let parent = arena.close(0).unwrap();
        arena.finish();
        let first = child.owner(&key).ok().unwrap();
        let snapshot = parent.with_entries(parent.to_vec());
        drop(parent);
        drop(child);
        assert!(matches!(snapshot.0, Entries::Owned(..)));
        assert!(snapshot.is_shadowed(0));
        assert!(!snapshot.is_shadowed(1));
        let second = snapshot.owner(&key).ok().unwrap();
        assert!(StrOwner::ptr_eq(&first, &second));
        assert!(size_of::<ObjectFields>() <= size_of::<(Fields, Owners)>());
    }
}
