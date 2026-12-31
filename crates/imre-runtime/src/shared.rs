//! Single-threaded strong and weak owners for objects passed across the native ABI.

use std::alloc::{AllocError, Allocator, Global, Layout};
use std::borrow::Borrow;
use std::cell::{Cell, UnsafeCell};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ops::Deref;
use std::ptr::NonNull;

mod observers;
use observers::Observers;

// Keep string metadata in the low bits of the weak count without enlarging
// short strings. The ASCII bit lets scans that already know the character
// count translate offsets without a table lookup for every character.
const CACHED: usize = 1;
const ASCII: usize = 2;
const FLAGS: usize = CACHED | ASCII;

pub(crate) const ALIGN: usize = align_of::<Allocation<()>>();

#[repr(C, align(8))]
struct Allocation<T> {
    // The first field is the value pointer exposed to generated code.
    value: UnsafeCell<MaybeUninit<T>>,
    strong: Cell<usize>,
    // Strong owners collectively hold one weak count until the value drops.
    weak: Observers,
}

impl<T> Allocation<T> {
    fn forget_metadata(&self) {
        self.weak.detach_utf8();
        if self.weak.flags() == 0 {
            return;
        }
        if self.weak.flags() & CACHED != 0 {
            crate::string_cache::forget(std::ptr::from_ref(self).addr());
        }
        self.weak.set_flags(0);
    }
}

#[repr(transparent)]
pub(crate) struct Shared<T>(NonNull<Allocation<T>>);

pub(crate) struct Weak<T>(Option<NonNull<Allocation<T>>>);

#[inline]
fn increment(count: &Cell<usize>, additional: usize) {
    count.set(
        count
            .get()
            .checked_add(additional)
            .unwrap_or_else(|| std::process::abort()),
    );
}

// Python.h distinguishes these three kinds by their low four bits. This
// changes the allocation alignment without rounding up the requested size.
const STRING_SLOT: Layout = Layout::new::<Allocation<crate::Str>>();
const LIST_SLOT: Layout = Layout::new::<Allocation<crate::List>>();
const OBJECT_SLOT: Layout = Layout::new::<Allocation<crate::objects::Object>>();
const _: () = {
    assert!(std::mem::offset_of!(Allocation<crate::Str>, value) == 0);
    assert!(std::mem::offset_of!(Allocation<crate::List>, value) == 0);
    assert!(std::mem::offset_of!(Allocation<crate::objects::Object>, value) == 0);
};
struct SlotAlloc;

#[inline]
fn slot_layout(layout: Layout) -> Layout {
    if layout == STRING_SLOT || layout == LIST_SLOT || layout == OBJECT_SLOT {
        layout.align_to(16).expect("valid shared slot")
    } else {
        layout
    }
}

// SAFETY: only alignment increases. Reporting the exact requested size
// ensures every fitting deallocation layout maps to the same Global layout.
unsafe impl Allocator for SlotAlloc {
    #[inline]
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let data = Global.allocate(slot_layout(layout))?;
        Ok(NonNull::slice_from_raw_parts(data.cast(), layout.size()))
    }

    #[inline]
    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        // SAFETY: allocate used this same layout for the supplied block.
        unsafe { Global.deallocate(ptr, slot_layout(layout)) }
    }
}

type Slot<T> = Box<MaybeUninit<Allocation<T>>, SlotAlloc>;
type Spare = Slot<crate::Str>;

struct Spares {
    slots: [Cell<Option<Spare>>; 64],
    len: Cell<usize>,
}

thread_local! {
    // Splits and row readers allocate and drop short strings in groups.
    // Cache only empty slots. Drop all of them when the thread exits.
    static SPARES: Spares = const { Spares {
        slots: [const { Cell::new(None) }; 64],
        len: Cell::new(0),
    }};
}

impl Spares {
    fn pop(&self) -> Option<Spare> {
        let top = self.len.get().checked_sub(1)?;
        self.len.set(top);
        self.slots[top].take()
    }

    fn push(&self, slot: Spare) {
        let top = self.len.get();
        if let Some(vacant) = self.slots.get(top) {
            vacant.set(Some(slot));
            self.len.set(top + 1);
        }
    }
}

/// Reuses only storage with the same size and alignment as the original box.
fn empty_slot<T>() -> Result<Slot<T>, AllocError> {
    if Layout::new::<Allocation<T>>() == STRING_SLOT
        && let Ok(Some(slot)) = SPARES.try_with(Spares::pop)
    {
        let (pointer, alloc) = Box::into_raw_with_allocator(slot);
        // SAFETY: both uninitialized boxes have equal layout and the same allocator.
        return Ok(unsafe { Box::from_raw_in(pointer.cast(), alloc) });
    }
    crate::fallible_box::uninit_in(SlotAlloc)
}

fn release_weak<T>(pointer: NonNull<Allocation<T>>) {
    // SAFETY: the caller transfers a live weak count, including the implicit one.
    let allocation = unsafe { pointer.as_ref() };
    if allocation.weak.release() == 0 {
        if Layout::new::<Allocation<T>>() == STRING_SLOT {
            // SAFETY: the value was dropped and every owner and observer is gone.
            // The uninitialized box has the original allocation's size and alignment.
            let slot: Spare = unsafe { Box::from_raw_in(pointer.cast().as_ptr(), SlotAlloc) };
            let _ = SPARES.try_with(|slots| slots.push(slot));
            return;
        }
        // SAFETY: the last strong owner already dropped value. The final weak
        // owner releases the original Box with its exact type and allocator.
        drop(unsafe { Box::from_raw_in(pointer.as_ptr(), SlotAlloc) });
    }
}

impl<T> Shared<T> {
    pub(crate) fn try_new(value: T) -> Result<Self, AllocError> {
        // Allocate before suppressing the value's destructor so a refused
        // slot allocation also drops any resources owned by value.
        let mut slot = empty_slot::<T>()?;
        slot.write(Allocation {
            value: UnsafeCell::new(MaybeUninit::new(value)),
            strong: Cell::new(1),
            weak: Observers::new(),
        });
        // SAFETY: write initialized every field above.
        Ok(Self(NonNull::from(Box::leak(unsafe {
            slot.assume_init()
        }))))
    }

    pub(crate) fn new(value: T) -> Self {
        Self::try_new(value).unwrap_or_else(|_| {
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<Allocation<T>>())
        })
    }

    pub(crate) fn as_ptr(this: &Self) -> *const T {
        this.0.cast::<T>().as_ptr()
    }

    pub(crate) fn into_raw(this: Self) -> *const T {
        let pointer = Self::as_ptr(&this);
        std::mem::forget(this);
        pointer
    }

    /// Reconstitute one strong count transferred by into_raw.
    pub(crate) unsafe fn from_raw(pointer: *const T) -> Self {
        // SAFETY: value is the first field and its wrappers preserve the layout.
        Self(unsafe { NonNull::new_unchecked(pointer.cast_mut().cast()) })
    }

    /// Acquire one strong count while the supplied string word stays rooted.
    pub(crate) unsafe fn acquire_word(word: crate::Word) -> Self {
        // SAFETY: the caller roots this exact native value for the acquisition.
        let owner = ManuallyDrop::new(unsafe { Self::from_raw(word as *const T) });
        Self::clone(&owner)
    }

    pub(crate) unsafe fn increment_strong_count(pointer: *const T) {
        // SAFETY: the caller roots the owner being copied.
        let owner = ManuallyDrop::new(unsafe { Self::from_raw(pointer) });
        std::mem::forget(Self::clone(&owner));
    }

    /// Acquire `copies` references for each input word, including repeated aliases.
    ///
    /// # Safety
    /// Every non-null word must point to a live value owned by this Shared type.
    pub(crate) unsafe fn retain_repeated_words(words: &[crate::Word], copies: usize) {
        for &word in words {
            if let Some(allocation) = NonNull::new(word as *mut Allocation<T>) {
                // SAFETY: a raw Shared value points to the first field of its live allocation.
                increment(&unsafe { allocation.as_ref() }.strong, copies);
            }
        }
    }

    pub(crate) unsafe fn decrement_strong_count(pointer: *const T) {
        // SAFETY: the caller transfers exactly one live strong count.
        drop(unsafe { Self::from_raw(pointer) });
    }

    pub(crate) fn strong_count(this: &Self) -> usize {
        // SAFETY: this strong owner keeps the allocation live.
        unsafe { this.0.as_ref() }.strong.get()
    }

    pub(crate) fn ptr_eq(this: &Self, other: &Self) -> bool {
        this.0 == other.0
    }

    pub(crate) fn downgrade(this: &Self) -> Weak<T> {
        // SAFETY: this strong owner keeps the allocation live.
        unsafe { this.0.as_ref() }.weak.acquire();
        Weak(Some(this.0))
    }

    /// # Safety
    /// The strong count must have just reached zero. The value is still initialized.
    #[inline(never)]
    unsafe fn drop_slow(&mut self) {
        // Keep the allocation alive while dropping the value, including on unwind.
        let _implicit = Weak(Some(self.0));
        // SAFETY: the last strong owner has exclusive access to the initialized value.
        unsafe {
            let allocation = self.0.as_ref();
            allocation.forget_metadata();
            (*allocation.value.get()).assume_init_drop();
        }
    }

    pub(crate) fn try_unwrap(this: Self) -> Result<T, Self> {
        // SAFETY: this strong owner keeps the allocation alive.
        let allocation = unsafe { this.0.as_ref() };
        if allocation.strong.get() != 1 {
            return Err(this);
        }
        let this = ManuallyDrop::new(this);
        allocation.forget_metadata();
        allocation.strong.set(0);
        // SAFETY: the only strong count is consumed, and weak upgrades now fail.
        let value = unsafe { (*allocation.value.get()).assume_init_read() };
        release_weak(this.0);
        Ok(value)
    }

    /// The value itself when this is its only owner, otherwise a clone.
    #[cfg(target_pointer_width = "32")]
    pub(crate) fn unwrap_or_clone(this: Self) -> T
    where
        T: Clone,
    {
        Self::try_unwrap(this).unwrap_or_else(|this| (*this).clone())
    }

    pub(crate) fn get_mut(this: &mut Self) -> Option<&mut T> {
        Self::unique(this, false)
    }

    fn unique(this: &mut Self, preserve_prefix: bool) -> Option<&mut T> {
        // SAFETY: this owner keeps the counters live.
        let allocation = unsafe { this.0.as_ref() };
        if allocation.strong.get() == 1 && allocation.weak.is_unique() {
            if !preserve_prefix {
                allocation.forget_metadata();
            } else {
                // An append preserves the old cursor but may introduce Unicode.
                allocation.weak.detach_utf8();
                if allocation.weak.flags() & ASCII != 0 {
                    allocation.weak.set_flags(allocation.weak.flags() & !ASCII);
                }
            }
            // SAFETY: there are no other owners or observers that could upgrade.
            Some(unsafe { (*allocation.value.get()).assume_init_mut() })
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn make_mut(this: &mut Self) -> &mut T
    where
        T: Clone + Default,
    {
        if Self::get_mut(this).is_none() {
            let value = if Self::strong_count(this) == 1 {
                // SAFETY: the sole strong owner has exclusive access. Moving
                // the value leaves an default value for the old slot to drop.
                let slot = unsafe { this.0.as_ref() }.value.get();
                // SAFETY: no other strong owner can access the initialized value.
                std::mem::take(unsafe { (*slot).assume_init_mut() })
            } else {
                (**this).clone()
            };
            *this = Self::new(value);
        }
        Self::get_mut(this).expect("unique new value owner")
    }
}

impl Shared<crate::Str> {
    #[inline]
    pub(crate) fn known_ascii(&self) -> bool {
        // SAFETY: the strong owner roots the allocation and its counters.
        unsafe { self.0.as_ref() }.weak.flags() & ASCII != 0
    }

    pub(crate) fn mark_ascii(&self) {
        // SAFETY: the strong owner roots the allocation and its counters.
        let weak = &unsafe { self.0.as_ref() }.weak;
        weak.set_flags(weak.flags() | ASCII);
    }

    pub(crate) fn has_cached_metadata(&self) -> bool {
        // SAFETY: the strong owner roots the allocation and its counters.
        unsafe { self.0.as_ref() }.weak.flags() & CACHED != 0
    }

    pub(crate) fn mark_cached(&self) {
        // SAFETY: the strong owner roots the allocation and its counters.
        let weak = &unsafe { self.0.as_ref() }.weak;
        weak.set_flags(weak.flags() | CACHED);
    }

    /// Every byte of the existing prefix must remain intact. All other
    /// edits must use get_mut, which invalidates all string metadata.
    pub(crate) fn get_mut_for_append(this: &mut Self) -> Option<&mut crate::Str> {
        Self::unique(this, true)
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        // SAFETY: self owns a live count in this single-threaded allocation.
        increment(&unsafe { self.0.as_ref() }.strong, 1);
        Self(self.0)
    }
}

impl<T> Drop for Shared<T> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: self owns exactly one strong count.
        let allocation = unsafe { self.0.as_ref() };
        let count = allocation.strong.get() - 1;
        allocation.strong.set(count);
        if count == 0 {
            // SAFETY: this was the last strong owner of the initialized value.
            unsafe { self.drop_slow() };
        }
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: a strong owner keeps the initialized value alive.
        unsafe { &*Self::as_ptr(self) }
    }
}

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T> Borrow<T> for Shared<T> {
    fn borrow(&self) -> &T {
        self
    }
}

impl<T: Hash> Hash for Shared<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_ref().hash(state);
    }
}

impl<T: fmt::Display> fmt::Display for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_ref(), f)
    }
}

impl<T> AsRef<T> for Shared<T> {
    fn as_ref(&self) -> &T {
        self
    }
}

impl<T: fmt::Debug> fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_ref(), f)
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl<T: Eq> Eq for Shared<T> {}

impl<T> Default for Weak<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Weak<T> {
    /// Compare allocation identity without reading a value whose last owner may have dropped.
    pub(crate) fn as_ptr(&self) -> *const T {
        self.0.map_or(std::ptr::null(), |p| p.cast::<T>().as_ptr())
    }

    pub(crate) fn strong_count(&self) -> usize {
        // SAFETY: a live weak observer roots the counters.
        self.0.map_or(0, |p| unsafe { p.as_ref() }.strong.get())
    }

    pub(crate) fn upgrade(&self) -> Option<Shared<T>> {
        let pointer = self.0?;
        // SAFETY: this weak owner keeps the counters alive even after value drops.
        let strong = &unsafe { pointer.as_ref() }.strong;
        if strong.get() == 0 {
            return None;
        }
        increment(strong, 1);
        Some(Shared(pointer))
    }
}

impl<T> Clone for Weak<T> {
    fn clone(&self) -> Self {
        if let Some(pointer) = self.0 {
            // SAFETY: this weak owner keeps the counter live.
            unsafe { pointer.as_ref() }.weak.acquire();
        }
        Self(self.0)
    }
}

impl<T> Drop for Weak<T> {
    fn drop(&mut self) {
        if let Some(pointer) = self.0 {
            release_weak(pointer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Debug)]
    struct CountDrop<'a>(&'a Cell<usize>);

    impl Drop for CountDrop<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn c_handles_fit_their_tags_without_growing_the_allocations() {
        assert_eq!(std::mem::size_of::<SlotAlloc>(), 0);
        assert_eq!(
            std::mem::size_of::<Slot<crate::Str>>(),
            std::mem::size_of::<usize>()
        );
        assert_eq!(
            std::mem::size_of::<Shared<crate::Str>>(),
            std::mem::size_of::<usize>()
        );
        // The integer-list allocation includes four inline words. Tag
        // alignment must not grow its 64-byte allocation.
        assert_eq!(crate::INLINE_INTS, 4);
        for (original, size) in [(STRING_SLOT, 40), (LIST_SLOT, 64), (OBJECT_SLOT, 64)] {
            let tagged = slot_layout(original);
            assert_eq!(tagged.size(), original.size());
            assert_eq!((tagged.size(), tagged.align()), (size, 16));
        }
    }

    #[test]
    fn a_spare_slot_waits_for_the_last_weak_observer() {
        let first = Shared::new(crate::Str::new("abcdefgh"));
        assert_eq!(crate::string_cursor::length(&first), 8);
        assert!(first.known_ascii());
        let address = Shared::as_ptr(&first);
        assert_eq!(address.addr() & 15, 0);
        let weak = Shared::downgrade(&first);
        drop(first);
        assert!(weak.upgrade().is_none());

        let other = Shared::new(crate::Str::new("other"));
        assert_ne!(Shared::as_ptr(&other), address);
        drop(weak);
        let next = Shared::new(crate::Str::new("é"));
        assert_eq!(Shared::as_ptr(&next), address);
        assert!(!next.known_ascii());
        assert_eq!(crate::string_cursor::length(&next), 1);
    }

    #[test]
    fn unwrap_moves_the_last_value_with_live_observers() {
        let drops = Cell::new(0);
        let owner = Shared::new(CountDrop(&drops));
        let shared = owner.clone();
        let weak = Shared::downgrade(&owner);
        let owner = Shared::try_unwrap(owner).unwrap_err();
        drop(shared);
        let value = Shared::try_unwrap(owner).unwrap();
        assert!(weak.upgrade().is_none());
        drop(weak);
        assert_eq!(drops.get(), 0);
        drop(value);
        assert_eq!(drops.get(), 1);
    }

    #[test]
    fn a_value_can_release_its_own_weak_observer_during_drop() {
        struct ObservesSelf(RefCell<Weak<ObservesSelf>>);
        impl Drop for ObservesSelf {
            fn drop(&mut self) {
                assert!(self.0.get_mut().upgrade().is_none());
            }
        }

        let owner = Shared::new(ObservesSelf(RefCell::default()));
        *owner.as_ref().0.borrow_mut() = Shared::downgrade(&owner);
        drop(owner);
    }

    #[test]
    fn a_panicking_value_releases_its_implicit_weak_count() {
        struct Panics;
        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("drop probe");
            }
        }

        let owner = Shared::new(Panics);
        let weak = Shared::downgrade(&owner);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(owner)));
        assert!(result.is_err());
        assert!(weak.upgrade().is_none());
    }
}
