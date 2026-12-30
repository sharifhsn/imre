//! Immutable bytes adopt a Vec allocation. Spare capacity provides an in-place
//! terminator for C. A full buffer needs a separate terminated copy only if C
//! requests one. In that case its original capacity equals its length.
use std::alloc::AllocError;
use std::alloc::{Layout, alloc, dealloc};
use std::hash::{Hash, Hasher};
use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};
use triomphe::{Arc, ArcBorrow};

/// Storage behind one immutable Python bytes object.
pub struct Bytes {
    data: NonNull<u8>,
    len: usize,
    // An odd capacity tag or a pointer to an aligned, owned copy.
    end: AtomicPtr<u8>,
}

const _: () = assert!(size_of::<Bytes>() == size_of::<Vec<u8>>());

// SAFETY: each Bytes exclusively owns the original buffer and optional copy.
unsafe impl Send for Bytes {}
// SAFETY: concurrent readers see immutable bytes. Publication of a terminated
// copy is atomic. C may write only to a fresh, unpublished constructor result.
unsafe impl Sync for Bytes {}

fn tagged(cap: usize) -> *mut u8 {
    debug_assert!(cap <= isize::MAX as usize);
    ptr::without_provenance_mut(cap << 1 | 1)
}

fn capacity(end: *mut u8) -> Option<usize> {
    (end.addr() & 1 != 0).then_some(end.addr() >> 1)
}

fn copy_layout(len: usize) -> Result<Layout, AllocError> {
    Layout::from_size_align(len + 1, 2).map_err(|_| AllocError)
}

impl From<Vec<u8>> for Bytes {
    fn from(mut bytes: Vec<u8>) -> Self {
        if let Some(tail) = bytes.spare_capacity_mut().first_mut() {
            tail.write(0);
        }
        let (data, len, cap) = bytes.into_raw_parts();
        Self {
            data: NonNull::new(data).unwrap(),
            len,
            end: AtomicPtr::new(tagged(cap)),
        }
    }
}

impl Bytes {
    pub(crate) fn as_slice(&self) -> &[u8] {
        self
    }
    /// Readable for len bytes. Even a zero-length memcpy needs a valid C
    /// address, whereas an empty Vec can hold a dangling pointer.
    pub(crate) fn c_span(&self) -> *const u8 {
        if self.len == 0 {
            static EMPTY: u8 = 0;
            ptr::from_ref(&EMPTY)
        } else {
            self.data.as_ptr()
        }
    }

    pub(crate) fn c_buffer(&self) -> Result<*mut u8, AllocError> {
        let end = self.end.load(Ordering::Acquire);
        match capacity(end) {
            None => Ok(end),
            Some(cap) if cap > self.len => Ok(self.data.as_ptr()),
            Some(0) => Ok(self.c_span().cast_mut()),
            Some(_) => self.copy_for_c(end),
        }
    }

    #[cold]
    fn copy_for_c(&self, end: *mut u8) -> Result<*mut u8, AllocError> {
        let layout = copy_layout(self.len)?;
        // SAFETY: this layout includes at least the terminator.
        let copy = unsafe { alloc(layout) };
        if copy.is_null() {
            return Err(AllocError);
        }
        // SAFETY: this allocation is disjoint and can hold len+1 bytes.
        unsafe {
            self.data.as_ptr().copy_to_nonoverlapping(copy, self.len);
            copy.add(self.len).write(0);
        }
        Ok(
            match self
                .end
                .compare_exchange(end, copy, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => copy,
                Err(published) => {
                    // SAFETY: we still own this unused allocation with this layout.
                    unsafe { dealloc(copy, layout) };
                    published
                }
            },
        )
    }

    fn take_buffer(&mut self) -> Vec<u8> {
        let mut original = ManuallyDrop::new(std::mem::take(self));
        // SAFETY: the old value cannot be dropped or read again.
        unsafe { original.recover() }
    }

    /// The caller must suppress any further access or drop of this value.
    unsafe fn recover(&mut self) -> Vec<u8> {
        let end = *self.end.get_mut();
        let len = self.len;
        let cap = capacity(end).unwrap_or_else(|| {
            // SAFETY: this full buffer owns a copy allocated with this layout.
            unsafe { dealloc(end, copy_layout(len).unwrap()) };
            len
        });
        // SAFETY: caller takes sole ownership of the original Vec's raw parts.
        unsafe { Vec::from_raw_parts(self.data.as_ptr(), len, cap) }
    }

    /// BytesIO can edit its storage after obtaining exclusive ownership.
    pub(crate) fn edit<R>(&mut self, edit: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        struct Freeze<'a>(&'a mut Bytes, Vec<u8>);
        impl Drop for Freeze<'_> {
            fn drop(&mut self) {
                *self.0 = std::mem::take(&mut self.1).into();
            }
        }
        let buf = self.take_buffer();
        edit(&mut Freeze(self, buf).1)
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        // SAFETY: this is the final access.
        drop(unsafe { self.recover() });
    }
}

impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: these initialized bytes belong to self throughout the borrow.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr(), self.len) }
    }
}
impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Default for Bytes {
    fn default() -> Self {
        Vec::new().into()
    }
}
impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.deref().fmt(f)
    }
}
impl PartialEq for Bytes {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl Eq for Bytes {}
impl Hash for Bytes {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (**self).hash(state)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct BytesOwner(Arc<Bytes>);

impl BytesOwner {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(Arc::new(bytes.into()))
    }

    pub(crate) fn try_new(bytes: Vec<u8>) -> Result<Self, AllocError> {
        Arc::try_new(bytes.into()).map(Self).map_err(|_| AllocError)
    }

    pub(crate) fn for_c(mut bytes: Vec<u8>) -> Result<Self, AllocError> {
        bytes.try_reserve_exact(1).map_err(|_| AllocError)?;
        Self::try_new(bytes)
    }

    pub(crate) fn into_raw(this: Self) -> *const Bytes {
        Arc::into_raw(this.0)
    }

    pub(crate) fn as_ptr(&self) -> *const Bytes {
        self.0.as_ptr()
    }

    pub(crate) unsafe fn from_raw(ptr: *const Bytes) -> Self {
        // SAFETY: caller transfers one strong reference.
        Self(unsafe { Arc::from_raw(ptr) })
    }

    pub(crate) unsafe fn acquire(ptr: *const Bytes) -> Self {
        // SAFETY: caller roots these bytes throughout the increment.
        Self(unsafe { ArcBorrow::from_ptr(ptr) }.clone_arc())
    }

    pub(crate) fn get_mut(this: &mut Self) -> Option<&mut Bytes> {
        Arc::get_mut(&mut this.0)
    }

    pub(crate) fn unwrap_or_clone(mut this: Self) -> Vec<u8> {
        match Self::get_mut(&mut this) {
            Some(bytes) => bytes.take_buffer(),
            None => this.to_vec(),
        }
    }

    #[cfg(test)]
    pub(crate) fn strong_count(this: &Self) -> usize {
        Arc::strong_count(&this.0)
    }

    #[cfg(test)]
    pub(crate) fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl Deref for BytesOwner {
    type Target = Bytes;
    fn deref(&self) -> &Bytes {
        &self.0
    }
}
impl AsRef<Bytes> for BytesOwner {
    fn as_ref(&self) -> &Bytes {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(root: &BytesOwner) -> &[u8] {
        // SAFETY: the rooted buffer includes one trailing NUL.
        unsafe {
            let ptr = root.c_buffer().unwrap();
            std::slice::from_raw_parts(ptr, root.len() + 1)
        }
    }

    #[test]
    fn c_exposure_preserves_the_original_allocation_and_capacity() {
        for spare in 0..=2 {
            let mut input = b"a\0b\xff".to_vec();
            input.reserve_exact(spare);
            let (ptr, cap) = (input.as_ptr(), input.capacity());
            let root = BytesOwner::new(input);
            let terminated = span(&root);
            assert_eq!(terminated, b"a\0b\xff\0");
            assert_eq!(terminated.as_ptr() == ptr, cap > root.len());
            let recovered = BytesOwner::unwrap_or_clone(root);
            assert_eq!((recovered.as_ptr(), recovered.capacity()), (ptr, cap));
            assert_eq!(recovered, b"a\0b\xff");
        }
    }

    #[test]
    fn bytes_io_requires_exclusive_storage_and_invalidates_its_terminated_view() {
        for mut root in [BytesOwner::default(), BytesOwner::for_c(vec![]).unwrap()] {
            let snapshot = root.clone();
            assert_eq!(span(&snapshot), b"\0");
            assert!(BytesOwner::get_mut(&mut root).is_none());
            drop(snapshot);
            BytesOwner::get_mut(&mut root)
                .unwrap()
                .edit(|buf| *buf = vec![0, 255]);
            assert_eq!(span(&root), b"\0\xff\0");
            assert_eq!(BytesOwner::unwrap_or_clone(root), [0, 255]);
        }
    }

    #[test]
    fn simultaneous_c_exposures_share_one_buffer() {
        let root = BytesOwner::new(vec![255; 1024]);
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        span(&root).as_ptr().addr()
                    })
                })
                .collect();
            for thread in threads {
                assert_eq!(thread.join().unwrap(), span(&root).as_ptr().addr());
            }
        });
        assert!(span(&root).ends_with(b"\xff\0"));
    }
}
