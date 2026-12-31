//! Opaque, single-threaded Python.h references. Tagged native values preserve
//! list identity and allow PyList_GetItem to borrow the actual stored integer.

use super::{ModuleDef, Py, extensions_error};
use crate::Word;
use crate::objects::numeric::{self, NumericKind};
use crate::objects::records::{imre_record_release, imre_record_retain};
use crate::objects::{Object, imre_object_release, imre_object_retain};
use crate::{
    Bytes, BytesOwner, Int, Kind, List, Str, imre_int_release, imre_int_retain, imre_list_release,
    imre_list_retain,
};
use num_bigint::BigInt;
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

const BYTES: usize = 2;
const TEXT: usize = 8;
const BOX_MASK: usize = MASK | TEXT;
const NUMERIC: usize = 12;
const LIST: usize = 4;
const BIG_INT: usize = 6;
const MASK: usize = 7;
const _: () = assert!(
    align_of::<BigInt>() >= 8
        && align_of::<List>() >= 8
        && align_of::<Bytes>() >= 8
        && align_of::<Boxed>() >= 16
);

#[repr(align(16))]
pub(super) enum Boxed {
    Module(*const ModuleDef),
    Tuple(TupleItems),
    IntCallback(*const Word),
}

thread_local! {
    // Aliases to an existing callable must compare equal as PyObject pointers
    // while C owns it. Weak interning never prolongs the receiver's lifetime.
    static CALLBACKS: RefCell<HashMap<Word, Weak<Boxed>>> = RefCell::default();
}

/// Idle storage for calls of the same tuple capacity in one module.
#[derive(Default)]
pub(super) struct ArgumentCache(Cell<Option<Rc<Boxed>>>);

#[derive(Default)]
pub(super) struct TupleItems(SmallVec<[Py; 2]>);

impl TupleItems {
    pub(super) fn as_slice(&self) -> &[Py] {
        &self.0
    }
}

impl Drop for TupleItems {
    fn drop(&mut self) {
        for &item in &self.0 {
            // SAFETY: CallArguments clears borrowed items or acquires
            // independent references before the final Rc can be dropped.
            unsafe { item.release() }
        }
    }
}

struct CallArguments<'a> {
    tuple: Option<Rc<Boxed>>,
    cache: &'a ArgumentCache,
}

impl Drop for CallArguments<'_> {
    fn drop(&mut self) {
        let mut tuple = self.tuple.take().unwrap();
        if let Some(Boxed::Tuple(items)) = Rc::get_mut(&mut tuple) {
            items.0.clear();
            self.cache.0.set(Some(tuple));
        } else if let Boxed::Tuple(items) = &*tuple {
            // The extension kept this tuple. Give it its own references
            // before control returns to the native caller.
            for &item in items.as_slice() {
                // SAFETY: the native caller still roots the original handles.
                unsafe { item.retain() }
            }
        }
    }
}

/// Caller roots all argc handles until the function returns, including
/// through reentry. Only a tuple that outlives the call needs to own them.
pub(super) unsafe fn with_arguments<T>(
    cache: &ArgumentCache,
    args: *const Py,
    argc: usize,
    call: impl FnOnce(Py) -> T,
) -> T {
    let tuple = cache
        .0
        .take()
        .unwrap_or_else(|| Rc::new(Boxed::Tuple(TupleItems::default())));
    let mut guard = CallArguments {
        tuple: Some(tuple),
        cache,
    };
    let tuple = guard.tuple.as_mut().unwrap();
    let Some(Boxed::Tuple(items)) = Rc::get_mut(tuple) else {
        unreachable!("expected an unshared, empty tuple")
    };
    if argc != 0 {
        // SAFETY: the compiler supplied argc rooted handles.
        items
            .0
            .extend_from_slice(unsafe { std::slice::from_raw_parts(args, argc) });
    }
    call(Py(Rc::as_ptr(tuple).cast_mut().cast()))
}

impl Drop for Boxed {
    fn drop(&mut self) {
        match self {
            Self::IntCallback(record) => {
                let _ = CALLBACKS.try_with(|cache| cache.borrow_mut().remove(&(*record as Word)));
                // SAFETY: this handle owns one callable record reference.
                unsafe { imre_record_release(*record) };
            }
            Self::Module(def) => {
                // SAFETY: C keeps its module definition and function pointers
                // alive until shutdown. Only the final owning reference gets here.
                if let Some(free) = unsafe { (**def).free } {
                    // SAFETY: the C hook receives its still-live module pointer.
                    unsafe { super::free_module(free, std::ptr::from_mut(self).cast()) };
                }
            }
            Self::Tuple(_) => {}
        }
    }
}

#[repr(transparent)]
pub(super) struct Owned(Py);

/// Python.h uses the extra scalar tag for bytes and arbitrary precision
/// integers. Keep a distinct ordinary integer owner when crossing that ABI.
pub(super) fn prepare_integer(value: &mut Int) {
    if let Some(n) = value.as_extended() {
        *value = Int(crate::Shared::into_raw(crate::wide_owner(BigInt::from(n))) as Word);
    }
}

/// The compiler calls this only for a positive inline value with tag 10.
#[unsafe(no_mangle)]
extern "C" fn imre_extension_integer(word: Word) -> Py {
    assert_eq!(word & 3, 2);
    Owned::integer(Int(word)).into_py()
}

/// The caller supplies a rooted native callable. Generated code drops
/// the returned handle on both return paths.
#[unsafe(no_mangle)]
unsafe extern "C" fn imre_extension_callback(word: usize) -> Py {
    let object = CALLBACKS.with_borrow_mut(|cache| {
        if let Some(existing) = cache.get(&word).and_then(Weak::upgrade) {
            return existing;
        }
        // SAFETY: the exact callable word points to a rooted native record.
        unsafe { imre_record_retain(word as *const usize) };
        let object = Rc::new(Boxed::IntCallback(word as *const usize));
        cache.insert(word, Rc::downgrade(&object));
        object
    });
    Py(Rc::into_raw(object).cast_mut().cast())
}

impl Owned {
    pub(super) fn new(object: Boxed) -> Self {
        Self(Py(Rc::into_raw(Rc::new(object)).cast_mut().cast()))
    }

    pub(super) fn integer(mut value: Int) -> Self {
        prepare_integer(&mut value);
        Self(Py::integer(value.into_raw()))
    }

    pub(super) fn try_bytes(value: Vec<u8>) -> Option<Self> {
        let root = BytesOwner::for_c(value).ok()?;
        Some(Self(Py::bits(BytesOwner::into_raw(root) as usize | BYTES)))
    }

    pub(super) fn as_py(&self) -> Py {
        self.0
    }

    /// Transfers a reference returned by an extension to Rust cleanup.
    pub(super) unsafe fn take(value: Py) -> Self {
        Self(value)
    }

    pub(super) fn into_py(self) -> Py {
        std::mem::ManuallyDrop::new(self).0
    }

    /// Returns an independently owned value in the calling module's native ABI.
    pub(super) fn into_native(self, kind: u32) -> Option<Word> {
        let value = self.0;
        // SAFETY: self roots this particular handle throughout inspection/acquisition.
        unsafe {
            match kind {
                0 if value == Py::NONE => Some(0),
                1 if let Some(word) = value.int_word() => {
                    std::mem::forget(self);
                    Some(word)
                }
                2 | 6 if let Some(bytes) = value.bytes() => {
                    std::mem::forget(self);
                    Some(bytes as Word | Word::from(kind == 6))
                }
                5 | 6 if let Some(text) = value.text() => {
                    std::mem::forget(self);
                    Some(text as Word)
                }
                3 if let Some(list) = value.list() => {
                    std::mem::forget(self);
                    Some(list as Word)
                }
                4 if let Some(Boxed::IntCallback(record)) = value.boxed() => {
                    imre_record_retain(*record);
                    Some(*record as Word)
                }
                7..=9
                    if let Some(object) = value.numeric()
                        && matches!(
                            (kind, numeric::kind(&*object)),
                            (7, Some(NumericKind::Array))
                                | (8, Some(NumericKind::FloatView))
                                | (9, Some(NumericKind::ByteView))
                        ) =>
                {
                    std::mem::forget(self);
                    Some(object as usize)
                }
                _ => extensions_error(
                    Kind::TypeError,
                    "extension result does not match its declared type",
                    None,
                ),
            }
        }
    }
}

impl Clone for Owned {
    fn clone(&self) -> Self {
        // SAFETY: self owns the source reference.
        unsafe { self.0.retain() };
        Self(self.0)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: exactly one owned reference is being consumed.
        unsafe { self.0.release() }
    }
}

impl Py {
    // A bytes tag with a null payload denotes None.
    pub(super) const NONE: Self = Self(std::ptr::without_provenance_mut(BYTES));

    pub(super) fn bits(word: usize) -> Self {
        Self(std::ptr::with_exposed_provenance_mut(word))
    }

    pub(super) fn integer(word: Word) -> Self {
        debug_assert_ne!(word & 3, 2);
        let word = if word & 1 == 1 {
            word
        } else {
            word | BIG_INT as Word
        };
        Self::bits(crate::usize_of(word))
    }

    pub(super) fn int_word(self) -> Option<Word> {
        let word = self.0.addr();
        if word & 1 == 1 {
            Some(word as Word)
        } else if word & MASK == BIG_INT {
            Some((word & !MASK) as Word)
        } else {
            None
        }
    }

    pub(super) fn bytes(self) -> Option<*const Bytes> {
        (self != Self::NONE && self.0.addr() & MASK == BYTES)
            .then(|| self.0.map_addr(|a| a & !MASK).cast_const().cast())
    }

    // SlotAlloc aligns native strings, lists and numeric objects to 16 bytes.
    fn aligned<T>(self, tag: usize) -> Option<*const T> {
        (self.0.addr() & BOX_MASK == tag)
            .then(|| self.0.map_addr(|a| a & !BOX_MASK).cast_const().cast())
    }

    pub(super) fn text(self) -> Option<*const Str> {
        self.aligned(TEXT)
    }

    pub(super) fn list(self) -> Option<*const List> {
        self.aligned(LIST)
    }

    pub(super) fn numeric(self) -> Option<*const Object> {
        self.aligned(NUMERIC)
    }

    /// Caller roots this opaque PyObject for the entire returned reference.
    pub(super) unsafe fn boxed<'a>(self) -> Option<&'a Boxed> {
        if self.0.is_null() || self.0.addr() & BOX_MASK != 0 || self.exception_kind().is_some() {
            return None;
        }
        // SAFETY: all remaining valid untagged pointers are Rc<Boxed> payloads.
        Some(unsafe { &*self.0.cast::<Boxed>() })
    }

    pub(super) unsafe fn retain(self) {
        if let Some(word) = self.int_word() {
            // SAFETY: the caller roots the integer through this acquisition.
            unsafe { imre_int_retain(word) };
        } else if let Some(bytes) = self.bytes() {
            // SAFETY: C roots a native bytes reference.
            unsafe { crate::retain_bytes(bytes) };
        } else if let Some(text) = self.text() {
            // SAFETY: C roots a native string reference.
            unsafe { crate::imre_str_retain(text) };
        } else if let Some(list) = self.list() {
            // SAFETY: this tag carries the original list, with no copied backing storage.
            unsafe { imre_list_retain(list) };
        } else if let Some(object) = self.numeric() {
            // SAFETY: the caller agrees to keep the numeric object alive during acquisition.
            unsafe { imre_object_retain(object) };
        } else if !self.0.is_null() && self != Self::NONE && self.exception_kind().is_none() {
            // SAFETY: all remaining valid handles are independently counted boxed objects.
            unsafe { Rc::increment_strong_count(self.0.cast::<Boxed>()) };
        }
    }

    pub(super) unsafe fn release(self) {
        if let Some(word) = self.int_word() {
            // SAFETY: the caller transfers one integer reference.
            unsafe { imre_int_release(word) };
        } else if let Some(bytes) = self.bytes() {
            // SAFETY: C transfers a native bytes reference.
            unsafe { crate::release_bytes(bytes) };
        } else if let Some(text) = self.text() {
            // SAFETY: C transfers a native string reference.
            unsafe { crate::imre_str_release(text) };
        } else if let Some(list) = self.list() {
            // SAFETY: the caller transfers a reference to this exact native list.
            unsafe { imre_list_release(list) };
        } else if let Some(object) = self.numeric() {
            // SAFETY: the caller transfers one numeric object reference.
            unsafe { imre_object_release(object) };
        } else if !self.0.is_null() && self != Self::NONE && self.exception_kind().is_none() {
            // SAFETY: the caller transfers one boxed-object reference.
            unsafe { Rc::decrement_strong_count(self.0.cast::<Boxed>()) };
        }
    }
}

#[test]
fn extension_calls_reuse_storage_without_inheriting_oversized_buffers() {
    // This test exercises slot selection without loading a C module.
    let module = super::LoadedModule::new(Owned(Py::NONE));
    let values = [Py::NONE; 65];
    let call = |argc: u32| {
        let root = module.for_arity(argc);
        let args = &values[..argc as usize];
        // SAFETY: the slice contains argc immortal None handles.
        unsafe { with_arguments(&root.arguments, args.as_ptr(), args.len(), |_| ()) };
        let tuple = root.arguments.0.take().unwrap();
        let Boxed::Tuple(items) = &*tuple else {
            unreachable!()
        };
        assert!(items.as_slice().is_empty());
        assert!(items.0.capacity() >= args.len());
        assert!(items.0.capacity() <= args.len().max(2).next_power_of_two());
        let storage = items.0.as_ptr();
        root.arguments.0.set(Some(tuple));
        storage
    };

    let buffers: Vec<_> = (0..=65).map(call).collect();
    for (n, storage) in buffers.into_iter().enumerate().rev() {
        assert_eq!(call(n as u32), storage, "new buffer for {n} arguments");
    }
}
