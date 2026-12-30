//! Fallible allocation with the stable allocator API.
//!
//! Box::try_new and Box::try_new_uninit_in require allocator_ext on
//! Rust 1.101. Never replace a recoverable refusal with an infallible
//! allocation. The exact allocator that produced the memory travels
//! with the box, including for allocator types with state.

use std::alloc::{AllocError, Allocator, Global, Layout};
use std::mem::MaybeUninit;
use std::ptr::NonNull;

#[inline]
pub(crate) fn uninit_in<T, A: Allocator>(
    allocator: A,
) -> Result<Box<MaybeUninit<T>, A>, AllocError> {
    let layout = Layout::new::<MaybeUninit<T>>();
    let data = if layout.size() == 0 {
        NonNull::dangling()
    } else {
        allocator.allocate(layout)?.cast::<MaybeUninit<T>>()
    };
    // SAFETY: for a nonempty T the allocator returned unique storage
    // fitting this exact layout. MaybeUninit has no initialization
    // requirement. A zero-sized box requires only an aligned non-null
    // pointer. Ownership of the allocation and allocator transfers once.
    Ok(unsafe { Box::from_raw_in(data.as_ptr(), allocator) })
}

#[inline]
fn try_new_in<T, A: Allocator>(value: T, allocator: A) -> Result<Box<T, A>, AllocError> {
    // On refusal the argument is still on the stack and drops normally.
    Ok(Box::write(uninit_in(allocator)?, value))
}

#[inline]
pub(crate) fn try_box<T>(value: T) -> Result<Box<T>, AllocError> {
    try_new_in(value, Global)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Probe<'a> {
        deny: bool,
        live: &'a Cell<Option<(NonNull<u8>, Layout)>>,
    }

    // SAFETY: every successful request and its matching release use
    // Global and the same layout. A Probe may refuse any second request.
    unsafe impl Allocator for Probe<'_> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            if self.deny || self.live.get().is_some() {
                return Err(AllocError);
            }
            let block = Global.allocate(layout)?;
            self.live.set(Some((block.cast(), layout)));
            Ok(NonNull::slice_from_raw_parts(block.cast(), layout.size()))
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            assert_eq!(self.live.take(), Some((ptr, layout)));
            // SAFETY: the pointer and layout match the successful call above.
            unsafe {
                Global.deallocate(ptr, layout);
            }
        }
    }

    #[repr(align(128))]
    struct Payload<'a>(&'a Cell<usize>);
    impl Drop for Payload<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn refused_allocation_drops_the_argument_once() {
        let live = Cell::new(None);
        let drops = Cell::new(0);
        let result = try_new_in(
            Payload(&drops),
            Probe {
                deny: true,
                live: &live,
            },
        );
        assert!(result.is_err());
        assert_eq!(drops.get(), 1);
        assert!(live.get().is_none());
    }

    #[test]
    fn matching_allocator_releases_an_aligned_value_once() {
        let live = Cell::new(None);
        let drops = Cell::new(0);
        let value = try_new_in(
            Payload(&drops),
            Probe {
                deny: false,
                live: &live,
            },
        )
        .unwrap();
        assert_eq!(live.get().unwrap().1, Layout::new::<Payload<'_>>());
        assert_eq!(std::ptr::from_ref(&*value).addr() % 128, 0);
        assert_eq!(drops.get(), 0);
        drop(value);
        assert_eq!(drops.get(), 1);
        assert!(live.get().is_none());
    }

    #[test]
    fn zero_size_needs_no_allocation_even_with_strict_alignment() {
        #[repr(align(256))]
        struct Marker;
        let live = Cell::new(None);
        let value = try_new_in(
            Marker,
            Probe {
                deny: true,
                live: &live,
            },
        )
        .unwrap();
        assert_eq!(std::ptr::from_ref(&*value).addr() % 256, 0);
        drop(value);
        assert!(live.get().is_none());
    }
}
