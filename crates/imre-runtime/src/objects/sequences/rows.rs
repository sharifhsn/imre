//! A final, unobserved list of integer lists can provide both the handle
//! and its reserved words for a later join. Keep only small, empty buffers.
//! Row values never survive in this cache.

use crate::ObjectOwner;
use std::cell::RefCell;

use super::{Error, Object, Result, Storage, StorageCell, Words};

const MAX_CAPACITY: usize = 32;

thread_local! {
    static EMPTY: RefCell<[Option<ObjectOwner>; 2]> = const { RefCell::new([None, None]) };
}

/// Called only for a unique, exact list of integer lists. Check the full
/// descriptor again before releasing the children. A weak reference must
/// expire with its original allocation, even when all strong aliases are gone.
pub(in crate::objects) fn recycle(mut owner: ObjectOwner) {
    let _ = EMPTY.try_with(|pool| {
        let Ok(mut pool) = pool.try_borrow_mut() else {
            return;
        };
        if pool[1].is_some() {
            return;
        }
        let Some(value) = ObjectOwner::get_mut(&mut owner) else {
            return;
        };
        let Storage::Sequence(rows) = value.0.0.get_mut() else {
            return;
        };
        if rows.kind.raw() != 4
            || rows.values.capacity() > MAX_CAPACITY
            || rows.mock_call_list.get()
        {
            return;
        }
        // Only integer list owners are released here. Neither their elements
        // nor the lists can execute Python callbacks during destruction.
        rows.clear_integer_rows();
        rows.forget_order();
        rows.update_header();
        pool[1] = pool[0].take();
        pool[0] = Some(owner);
    });
}

pub(super) fn reserved(count: usize) -> Result<ObjectOwner> {
    let cached = if count <= MAX_CAPACITY {
        EMPTY
            .try_with(|pool| {
                let Ok(mut pool) = pool.try_borrow_mut() else {
                    return None;
                };
                let next = pool[1].take();
                std::mem::replace(&mut pool[0], next)
            })
            .ok()
            .flatten()
    } else {
        None
    };
    let mut owner = match cached {
        Some(owner) => owner,
        None => ObjectOwner::try_new(Object(StorageCell::new(Storage::Sequence(Words::new(4)))))
            .map_err(|_| Error::memory_error())?,
    };
    let rows = words(&mut owner);
    debug_assert!(rows.values.is_empty());
    rows.values
        .try_reserve_exact(count)
        .map_err(|_| Error::allocation())?;
    Ok(owner)
}

#[inline]
pub(super) fn words(owner: &mut ObjectOwner) -> &mut Words {
    ObjectOwner::get_mut(owner)
        .expect("new sequence is private")
        .0
        .0
        .get_mut()
        .sequence_storage_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::release_object_owner;

    fn allocate(count: usize) -> ObjectOwner {
        reserved(count).unwrap_or_else(|_| panic!("could not allocate rows"))
    }

    fn retained() -> usize {
        EMPTY.with(|pool| pool.borrow().iter().flatten().count())
    }

    #[test]
    fn reuse_keeps_capacity_without_retaining_aliased_elements() {
        let mut group = allocate(9);
        let address = ObjectOwner::as_ptr(&group);
        let row = crate::new_list_owner(Vec::new());
        let child = crate::ListOwner::downgrade(&row);
        let rows = words(&mut group);
        let buffer = rows.values.as_ptr();
        rows.values
            .push(crate::ListOwner::into_raw(row.clone()) as crate::Word);
        rows.values
            .push(crate::ListOwner::into_raw(row) as crate::Word);
        rows.update_header();
        release_object_owner(group.clone());
        assert_eq!(retained(), 0);
        assert_eq!(child.strong_count(), 2);
        release_object_owner(group);
        assert!(child.upgrade().is_none());
        assert_eq!(retained(), 1);
        let mut next = allocate(5);
        assert_eq!(ObjectOwner::as_ptr(&next), address);
        let fresh = words(&mut next);
        assert_eq!(fresh.values.as_ptr(), buffer);
        assert!(fresh.values.is_empty());
    }

    #[test]
    fn skip_observable_large_and_reentrant_allocations() {
        let owner = allocate(4);
        let weak = ObjectOwner::downgrade(&owner);
        release_object_owner(owner);
        assert!(weak.upgrade().is_none());
        release_object_owner(allocate(MAX_CAPACITY + 1));
        let mut calls = allocate(5);
        words(&mut calls).mock_call_list.set(true);
        release_object_owner(calls);
        EMPTY.with(|pool| {
            let _borrow = pool.borrow_mut();
            release_object_owner(allocate(8));
        });
        assert_eq!(retained(), 0);
    }

    #[test]
    fn cap_retention_per_thread() {
        let groups = [allocate(7), allocate(10), allocate(15)];
        for group in groups {
            release_object_owner(group);
        }
        assert_eq!(retained(), 2);
        std::thread::spawn(|| assert_eq!(retained(), 0))
            .join()
            .unwrap();
        drop(allocate(8));
        drop(allocate(4));
        assert_eq!(retained(), 0);
    }
}
