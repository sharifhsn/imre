//! A bounded or unbounded ring of owned words. Removing an element transfers
//! its owner out of the storage borrow before destruction can run.
use crate::Word;

use std::collections::VecDeque;

use super::words::WordKind;
use super::*;

pub(super) type Deque = Ring<OwnedWord, WordKind>;

/// Ring storage shared by compiler-owned words and traced runtime object IDs.
#[derive(Clone)]
pub(crate) struct Ring<T, K = ()> {
    pub(crate) items: VecDeque<T>,
    kind: K,
    pub(crate) maxlen: Option<usize>,
    pub(crate) state: usize,
}

impl<T, K> Ring<T, K> {
    pub(crate) fn new(kind: K, maxlen: Option<usize>) -> Self {
        Self {
            items: VecDeque::new(),
            kind,
            maxlen,
            state: 0,
        }
    }

    /// Copy element references into an independent ring with the same bound.
    pub(crate) fn shallow_copy(&self) -> Result<Self, Error>
    where
        T: Clone,
        K: Copy,
    {
        let mut copy = Self::new(self.kind, self.maxlen);
        copy.items
            .try_reserve(self.items.len())
            .map_err(|_| Error::new(Kind::MemoryError, ""))?;
        copy.items.extend(self.items.iter().cloned());
        Ok(copy)
    }

    /// Normalize the half-open search range, including arbitrary-size Python integers.
    pub(crate) fn search_range(
        &self,
        start: Option<&Int>,
        stop: Option<&Int>,
    ) -> std::ops::Range<usize> {
        let length = self.items.len();
        let offset = |value: &Int| match crate::signed_index(value) {
            Some(i) if i < 0 => length.saturating_add_signed(i),
            Some(i) => length.min(i as usize),
            None if value.cmp(&Int::from(0)).is_lt() => 0,
            None => length,
        };
        start.map_or(0, offset)..stop.map_or(length, offset)
    }

    /// Reserve before acquiring the item and return an evicted owner to the caller.
    pub(crate) fn push(
        &mut self,
        left: bool,
        extending: bool,
        item: impl FnOnce() -> T,
    ) -> Result<Option<T>, Error> {
        if self.maxlen == Some(0) {
            if !extending {
                self.state = self.state.wrapping_add(1);
            }
            return Ok(None);
        }
        let removed = if self.maxlen == Some(self.items.len()) {
            if left {
                self.items.pop_back()
            } else {
                self.items.pop_front()
            }
        } else {
            self.items
                .try_reserve(1)
                .map_err(|_| Error::new(Kind::MemoryError, ""))?;
            None
        };
        if left {
            self.items.push_front(item());
        } else {
            self.items.push_back(item());
        }
        self.state = self.state.wrapping_add(1);
        Ok(removed)
    }

    /// Insert at a clipped offset without evicting an item from a full ring.
    pub(crate) fn insert(&mut self, index: &Int, item: T) -> Result<(), Error> {
        let index = crate::signed_index(index).ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
        let length = self.items.len();
        if self.maxlen == Some(length) {
            return Err(Error::new(
                Kind::IndexError,
                "deque already at its maximum size",
            ));
        }
        let position = if index < 0 {
            length.saturating_add_signed(index)
        } else {
            length.min(index as usize)
        };
        self.items
            .try_reserve(1)
            .map_err(|_| Error::new(Kind::MemoryError, ""))?;
        self.items.insert(position, item);
        self.state = self.state.wrapping_add(1);
        Ok(())
    }

    pub(crate) fn pop(&mut self, left: bool) -> Result<T, Error> {
        let item = if left {
            self.items.pop_front()
        } else {
            self.items.pop_back()
        };
        let item = item.ok_or_else(|| Error::new(Kind::IndexError, "pop from an empty deque"))?;
        self.state = self.state.wrapping_add(1);
        Ok(item)
    }

    /// Rotate existing owners in place and invalidate cursors on every nonsingleton ring.
    pub(crate) fn rotate(&mut self, count: &Int) -> Result<(), Error> {
        let n = crate::signed_index(count).ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
        let length = self.items.len();
        if length > 1 {
            let distance = n.unsigned_abs() % length;
            if n < 0 {
                self.items.rotate_left(distance);
            } else {
                self.items.rotate_right(distance);
            }
            self.state = self.state.wrapping_add(1);
        }
        Ok(())
    }

    /// Reverse the live items while keeping every cursor at its current position.
    pub(crate) fn reverse(&mut self) {
        self.items.make_contiguous().reverse();
    }

    /// Invalidate live cursors when an indexed removal succeeds.
    pub(crate) fn remove_at(&mut self, index: usize) -> Option<T> {
        let item = self.items.remove(index)?;
        self.state = self.state.wrapping_add(1);
        Some(item)
    }

    /// Advance a cursor, dropping its remaining items on a mutation error.
    pub(crate) fn cursor_item(
        &self,
        state: usize,
        remaining: &mut usize,
        reverse: bool,
    ) -> Result<Option<&T>, Error> {
        if (!reverse || *remaining != 0) && state != self.state {
            *remaining = 0;
            return Err(Error::new(
                Kind::RuntimeError,
                "deque mutated during iteration",
            ));
        }
        if *remaining == 0 {
            return Ok(None);
        }
        let index = if reverse {
            *remaining - 1
        } else {
            self.items.len() - *remaining
        };
        *remaining -= 1;
        Ok(Some(&self.items[index]))
    }

    /// Detach the old elements so their owners are released outside the storage borrow.
    pub(crate) fn take_items(&mut self) -> VecDeque<T> {
        if !self.items.is_empty() {
            self.state = self.state.wrapping_add(1);
        }
        std::mem::take(&mut self.items)
    }
}

const INDEX_OVERFLOW: &str = "cannot fit 'int' into an index-sized integer";

impl Deque {
    /// Convert an exact integer before normalizing negative positions against this ring.
    fn position(&self, at: &Int) -> Result<usize, Error> {
        let raw =
            crate::signed_index(at).ok_or_else(|| Error::new(Kind::IndexError, INDEX_OVERFLOW))?;
        crate::index(raw, self.items.len())
            .map_err(|_| Error::new(Kind::IndexError, "deque index out of range"))
    }

    /// Compare one pair of elements and resume after the child comparison.
    /// The traversal retains its deque roots; neither storage borrow escapes.
    pub(super) fn compare_entry(&self, other: &Self, position: usize) -> values::Comparison {
        if self.items.len() != other.items.len() {
            return values::Comparison::Done(false);
        }
        if position == self.items.len() {
            return values::Comparison::Done(true);
        }
        if self.kind != other.kind {
            return values::Comparison::Done(false);
        }
        values::Comparison::Child {
            left: self.items[position].word,
            right: other.items[position].word,
            kind: self.kind,
            resume: Some(position + 1),
        }
    }
}

impl Storage {
    fn deque(&self) -> &Deque {
        let Self::Deque(deque) = self else {
            fail("SystemError", "expected deque storage")
        };
        deque
    }

    fn deque_mut(&mut self) -> &mut Deque {
        let Self::Deque(deque) = self else {
            fail("SystemError", "expected deque storage")
        };
        deque
    }
}

/// Decode the bound before changing an existing deque. Zero represents None.
unsafe fn maxlen(limit: Word) -> Result<Option<usize>, Error> {
    if limit == 0 {
        return Ok(None);
    }
    // SAFETY: the caller roots the optional integer for the duration of conversion.
    let number = unsafe { Int::borrow(limit) };
    let n = number
        .as_small()
        .map(|n| n as isize)
        .or_else(|| number.big().to_isize())
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
    usize::try_from(n)
        .map(Some)
        .map_err(|_| Error::new(Kind::ValueError, "maxlen must be non-negative"))
}

/// # Safety
/// A nonzero limit is a rooted tagged Python integer. Zero represents None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_new(kind: u32, limit: Word) -> *const Object {
    // SAFETY: the caller supplies the rooted optional integer.
    let maxlen = match unsafe { maxlen(limit) } {
        Ok(bound) => bound,
        Err(error) => return error.returning(std::ptr::null()),
    };
    let deque = Deque::new(WordKind::new(kind), maxlen);
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Deque(Box::new(deque)),
    ))))
}

/// # Safety
/// The caller roots the deque and a word of its exact element kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_append(
    value: *const Object,
    word: Word,
    left: u32,
    extending: u32,
) {
    // SAFETY: acquisition cannot run user code; only independent owners leave
    // the closure, and evicted owners are dropped after storage access ends.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            let deque = storage.deque_mut();
            let kind = deque.kind;
            deque.push(left != 0, extending != 0, || kind.acquire(word))
        })
    };
    drop(finish(result, None));
}

/// # Safety
/// The caller roots the source deque during the shallow copy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_copy(value: *const Object) -> *const Object {
    // SAFETY: reserve before cloning, and only independent owners escape.
    let copy = unsafe {
        object(value)
            .0
            .with(|storage| storage.deque().shallow_copy())
    };
    finish(
        copy.map(|deque| {
            crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
                Storage::Deque(Box::new(deque)),
            ))))
        }),
        std::ptr::null(),
    )
}

/// # Safety
/// Both arguments are rooted deques of the same element type. A self-extension
/// iterates a shallow snapshot; all other extensions retain the live source.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_extend_source(
    target: *const Object,
    source: *const Object,
) -> *const Object {
    // SAFETY: the compiler roots both handles while the snapshot/owner is acquired.
    unsafe {
        if target == source {
            imre_deque_copy(source)
        } else {
            crate::ObjectOwner::into_raw(crate::ObjectOwner::acquire_word(crate::to_word(
                source as usize,
            )))
        }
    }
}

/// # Safety
/// The deque is rooted. A successful call transfers one exact-kind element.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_pop(value: *const Object, left: u32) -> Word {
    // SAFETY: only the detached owner escapes mutation.
    let item = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.deque_mut().pop(left != 0))
    };
    finish(item.map(OwnedWord::into_word), 0)
}

/// Explicit deque slot wrappers report integer conversion overflow before the bounds check.
///
/// # Safety
/// The caller roots the tagged integer throughout the conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_check_method_index(at: Word) {
    // SAFETY: the caller roots the tagged index.
    let at = unsafe { Int::borrow(at) };
    if crate::signed_index(&at).is_none() {
        Error::new(Kind::OverflowError, INDEX_OVERFLOW).returning(());
    }
}

/// # Safety
/// The caller roots the deque and tagged index while the selected element is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_get(value: *const Object, at: Word) -> Word {
    // SAFETY: the caller roots the deque and the tagged index while an element owner is cloned.
    let result = unsafe {
        let at = Int::borrow(at);
        object(value).0.with(|storage| {
            let deque = storage.deque();
            Ok(deque.items[deque.position(&at)?].clone().into_word())
        })
    };
    finish(result, 0)
}

/// # Safety
/// The caller roots the deque, integer index and element of the deque's exact kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_set(value: *const Object, at: Word, word: Word) {
    // SAFETY: acquire the new owner before releasing the displaced one outside the borrow.
    let result: Result<OwnedWord, Error> = unsafe {
        let at = Int::borrow(at);
        object(value).0.with_mut(|storage| {
            let deque = storage.deque_mut();
            let i = deque.position(&at)?;
            let new = deque.kind.acquire(word);
            Ok(std::mem::replace(&mut deque.items[i], new))
        })
    };
    if let Err(error) = result {
        error.returning(());
    }
}

/// # Safety
/// The caller roots the deque and the tagged integer index throughout removal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_delete(value: *const Object, at: Word) {
    // SAFETY: only the detached owner escapes the storage borrow.
    let result = unsafe {
        let at = Int::borrow(at);
        object(value).0.with_mut(|storage| {
            let deque = storage.deque_mut();
            let i = deque.position(&at)?;
            Ok(deque.remove_at(i))
        })
    };
    drop(finish(result, None));
}

/// # Safety
/// The caller roots a deque and a matching scalar needle throughout the comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_contains(value: *const Object, word: Word) -> u32 {
    // SAFETY: the checker admits only scalar integer, string, or boolean equality,
    // which cannot reenter while the caller's deque and needle are rooted.
    u32::from(unsafe {
        object(value).0.with(|storage| {
            let deque = storage.deque();
            deque
                .items
                .iter()
                .any(|item| values::equal(item.word, word, deque.kind))
        })
    })
}

/// Find the first equal scalar within the specified Python slice bounds.
///
/// # Safety
/// The caller roots the deque, its matching scalar needle, and both optional integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_index(
    value: *const Object,
    word: Word,
    start: Word,
    stop: Word,
) -> Word {
    // SAFETY: the checker admits only non-reentrant scalar equality. Zero denotes
    // an omitted bound, and every other bound is a canonical integer.
    let found = unsafe {
        let start = (start != 0).then(|| Int::borrow(start));
        let stop = (stop != 0).then(|| Int::borrow(stop));
        object(value).0.with(|storage| {
            let deque = storage.deque();
            deque
                .search_range(start.as_deref(), stop.as_deref())
                .find(|&i| values::equal(deque.items[i].word, word, deque.kind))
        })
    };
    match found {
        Some(i) => Int::from_usize(i).into_raw(),
        None => Error::new(Kind::ValueError, "deque.index(x): x not in deque").returning(0),
    }
}

/// # Safety
/// The caller roots this deque. Destruction follows detachment of the old ring.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_clear(value: *const Object) {
    // SAFETY: no element is released inside this storage borrow.
    let removed = unsafe { object(value).0.with_mut(|s| s.deque_mut().take_items()) };
    drop(removed);
}

/// Replace the bound and clear an existing deque before consuming its new iterable.
///
/// # Safety
/// The caller roots the deque and the optional tagged integer through this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_reset(value: *const Object, limit: Word) {
    // SAFETY: validate the caller's rooted bound before touching the receiver.
    let bound = match unsafe { maxlen(limit) } {
        Ok(bound) => bound,
        Err(error) => return error.returning(()),
    };
    // SAFETY: no element is released until aliases can see the cleared deque and its new bound.
    let removed = unsafe {
        object(value).0.with_mut(|storage| {
            let deque = storage.deque_mut();
            deque.maxlen = bound;
            deque.take_items()
        })
    };
    drop(removed);
}

/// # Safety
/// The caller roots the deque and tagged rotation count for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_rotate(value: *const Object, count: Word) {
    // SAFETY: rearranging the ring moves its existing owners without calling Python.
    let result = unsafe {
        let count = Int::borrow(count);
        object(value)
            .0
            .with_mut(|storage| storage.deque_mut().rotate(&count))
    };
    if let Err(error) = result {
        error.returning(());
    }
}

/// Reverse the owned words in place. Existing iterators keep their positions.
///
/// # Safety
/// The caller roots this deque until the exclusive storage borrow ends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_reverse(value: *const Object) {
    // SAFETY: no element is copied or released while rearranging the ring.
    unsafe {
        object(value).0.with_mut(|storage| {
            storage.deque_mut().reverse();
        });
    }
}

/// # Safety
/// The caller roots this deque while its length is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_len(value: *const Object) -> Word {
    // SAFETY: only the copied length escapes.
    Int::from_usize(unsafe { object(value).0.with(|storage| storage.deque().items.len()) })
        .into_raw()
}

/// # Safety
/// The caller roots this deque. The result is an owned optional integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_maxlen(value: *const Object) -> Word {
    // SAFETY: only the copied bound escapes.
    unsafe { object(value).0.with(|storage| storage.deque().maxlen) }
        .map_or(0, |n| Int::from_usize(n).into_raw())
}

pub(super) struct DequeIterator {
    owner: crate::ObjectOwner,
    state: usize,
    pub(super) remaining: usize,
    reverse: bool,
}

impl DequeIterator {
    pub(super) fn next(&mut self) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, Error> {
        // SAFETY: a cursor and its independently rooted deque are distinct
        // allocations; cloning a word cannot run a destructor or mutate storage.
        unsafe {
            self.owner.0.with(|storage| {
                let item =
                    storage
                        .deque()
                        .cursor_item(self.state, &mut self.remaining, self.reverse)?;
                Ok(item.map(|item| (item.clone(), None)))
            })
        }
    }
}

/// # Safety
/// The caller supplies a live deque; the returned cursor acquires its own root.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_deque_iter(value: *const Object, reverse: u32) -> *const Object {
    // SAFETY: the caller roots the exact deque throughout acquisition.
    let owner = unsafe { crate::ObjectOwner::acquire_word(crate::to_word(value as usize)) };
    // SAFETY: neither scalar snapshot can refer back into storage.
    let (state, remaining) = unsafe { owner.0.with(|s| (s.deque().state, s.deque().items.len())) };
    let iterator = DequeIterator {
        owner,
        state,
        remaining,
        reverse: reverse != 0,
    };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::DequeIterator(iterator),
    ))))
}
