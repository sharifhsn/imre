//! Immutable tuple records whose arity is known only at run time. Their
//! headers own the field layout just as a packed record header owns its block.
use crate::Word;

use super::*;
use crate::objects::{Error, Int, Kind, OwnedWord};

/// Membership in a variable-length tuple of exact strings.
///
/// # Safety
/// The caller roots the needle and an initialized tuple whose fields are exact strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_tuple_contains(
    needle: *const crate::Str,
    tuple: *const Word,
) -> bool {
    // SAFETY: the static element type guarantees a live string pointer in every field.
    unsafe {
        let fields = std::slice::from_raw_parts(tuple, descriptor(tuple).len());
        fields
            .iter()
            .any(|&field| (*(field as *const crate::Str)).as_str() == (*needle).as_str())
    }
}

/// Start an unpublished display; its element kinds can differ and its length may grow.
#[unsafe(no_mangle)]
pub extern "C" fn imre_tuple_buffer_new() -> *const Object {
    use crate::objects::{Storage, StorageCell};
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::TupleBuffer(Vec::new()),
    ))))
}

/// # Safety
/// The caller roots the private buffer and the value of the exact supplied kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_buffer_push(
    buffer: *const Object,
    kind: u32,
    word: Word,
) -> u32 {
    use crate::objects::{Storage, object};
    // SAFETY: only the lowering of a tuple display can access this private buffer.
    unsafe {
        object(buffer).0.with_mut(|storage| {
            let Storage::TupleBuffer(items) = storage else {
                unreachable!()
            };
            if items.try_reserve(1).is_err() {
                return Error::allocation().returning(0);
            }
            items.push(WordKind::new(kind).acquire(word));
            1
        })
    }
}

/// # Safety
/// The caller roots this private display buffer until the immutable result owns its fields.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_buffer_finish(buffer: *const Object) -> *const Word {
    use crate::objects::{Storage, object};
    // SAFETY: the buffer is live and inaccessible to any Python callback.
    let items = unsafe {
        object(buffer).0.with_mut(|storage| {
            let Storage::TupleBuffer(items) = storage else {
                unreachable!()
            };
            std::mem::take(items)
        })
    };
    match tuple_from_words(items.into_iter()) {
        Ok(tuple) => tuple.into_word() as *const Word,
        Err(error) => error.returning(std::ptr::null()),
    }
}

/// Build an ordinary immutable tuple, retaining the exact field representation of each word.
pub(in crate::objects) fn tuple_from_words(
    items: impl ExactSizeIterator<Item = OwnedWord>,
) -> Result<OwnedWord, Error> {
    let mut tuple = TupleBuilder::new(items.len())?;
    for item in items {
        tuple.push(item);
    }
    Ok(tuple.finish())
}

/// The header's tagged Rc points here; the descriptor must be the first field.
#[repr(C, align(8))]
pub(super) struct TupleLayout {
    descriptor: RecordDescriptor,
    kinds: Vec<u32>,
}

pub(super) const LAYOUT_TAG: usize = 4;
const _: () =
    assert!(align_of::<RecordDescriptor>() > LAYOUT_TAG && align_of::<TupleLayout>() > LAYOUT_TAG);

const SEMANTICS: RecordSemantics = RecordSemantics {
    kind: 1,
    flags: 3 | super::EXACT_TUPLE,
    name: std::ptr::null(),
    name_len: 0,
    qualified_name: std::ptr::null(),
    qualified_name_len: 0,
    fields: std::ptr::null(),
};

/// Allocate the final field block after the display finishes iterating. Only the
/// initialized prefix participates in cleanup until all fields are published.
struct TupleBuilder {
    base: std::ptr::NonNull<Header>,
    allocation: Layout,
    metadata: Option<Rc<TupleLayout>>,
}

impl TupleBuilder {
    fn new(capacity: usize) -> Result<Self, Error> {
        let allocation = Layout::array::<Word>(capacity)
            .and_then(|words| Layout::new::<Header>().extend(words))
            .map(|(layout, _)| layout)
            .map_err(|_| Error::allocation())?;
        let mut kinds = Vec::new();
        kinds
            .try_reserve_exact(capacity)
            .map_err(|_| Error::allocation())?;
        let metadata = Rc::new(TupleLayout {
            descriptor: RecordDescriptor {
                length: 0,
                kinds: kinds.as_ptr(),
                semantics: &SEMANTICS,
            },
            kinds,
        });
        // SAFETY: the layout includes the nonempty header and room for capacity words.
        let base = std::ptr::NonNull::new(unsafe { alloc(allocation) }.cast::<Header>())
            .ok_or_else(Error::allocation)?;
        Ok(Self {
            base,
            allocation,
            metadata: Some(metadata),
        })
    }

    fn len(&self) -> usize {
        self.metadata.as_ref().unwrap().descriptor.len()
    }

    /// # Safety
    /// The tuple remains rooted and has a valid descriptor. The builder has
    /// enough room for all fields, including those already initialized.
    unsafe fn extend_tuple(&mut self, tuple: *const usize) {
        // SAFETY: each descriptor entry gives the kind of its live field.
        // Acquire a new reference for each copy, including repeated fields.
        unsafe {
            let desc = descriptor(tuple);
            for i in 0..desc.length {
                let kind = WordKind::new(*desc.kinds.add(i));
                self.push(kind.acquire(kind.read_record_field(tuple.add(i))));
            }
        }
    }

    fn push(&mut self, item: OwnedWord) {
        let i = self.len();
        let meta = Rc::get_mut(self.metadata.as_mut().unwrap()).unwrap();
        assert!(i < (self.allocation.size() - size_of::<Header>()) / size_of::<Word>());
        meta.kinds.push(item.kind.raw());
        // SAFETY: the reserved, aligned slot at i is private and uninitialized.
        unsafe {
            item.initialize_record_field(self.base.as_ptr().add(1).cast::<Word>().add(i));
        }
        meta.descriptor.length += 1;
    }

    fn finish(mut self) -> OwnedWord {
        assert_eq!(self.allocation, layout(self.len()));
        let descriptor = Rc::into_raw(self.metadata.take().unwrap())
            .cast::<RecordDescriptor>()
            .map_addr(|addr| addr | LAYOUT_TAG);
        // SAFETY: every slot described by the now immutable metadata is initialized.
        // The ordinary final-record release owns both the allocation and its metadata.
        unsafe {
            self.base.as_ptr().write(Header {
                references: Cell::new(1),
                descriptor: Cell::new(descriptor),
            });
            OwnedWord::from_owned(self.base.as_ptr().add(1) as Word, WordKind::new(6))
        }
    }
}

impl Drop for TupleBuilder {
    fn drop(&mut self) {
        if let Some(meta) = &self.metadata {
            // SAFETY: before publication we own the allocation and exactly the
            // initialized prefix. An exception releases it in tuple order.
            unsafe {
                release_fields::<false>(
                    self.base.as_ptr().add(1).cast(),
                    &meta.descriptor,
                    0..meta.descriptor.len(),
                );
                dealloc(self.base.as_ptr().cast(), self.allocation);
            }
        }
    }
}

/// # Safety
/// The caller roots a native tuple and a canonical Python integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_repeat(tuple: *const usize, count: usize) -> *const usize {
    // SAFETY: both operands remain rooted for the entire operation.
    let Some(count) = (unsafe { crate::signed_index(&Int::borrow(count)) }) else {
        return Error::new(
            Kind::OverflowError,
            "cannot fit 'int' into an index-sized integer",
        )
        .returning(std::ptr::null());
    };
    let copies = usize::try_from(count).unwrap_or(0);
    // SAFETY: the live record owns its immutable descriptor.
    let len = unsafe { descriptor(tuple).length };
    // SAFETY: only an exact tuple can be reused, with an owned reference.
    if (copies == 1 || len == 0) && unsafe { imre_record_is_exact_tuple(tuple) } {
        // SAFETY: the input root remains live until we return.
        unsafe { imre_record_retain(tuple) };
        return tuple;
    }
    let Some(total) = len.checked_mul(copies) else {
        return Error::allocation().returning(std::ptr::null());
    };
    let mut out = match TupleBuilder::new(total) {
        Ok(builder) => builder,
        Err(err) => return err.returning(std::ptr::null()),
    };
    if len > 0 {
        for _ in 0..copies {
            // SAFETY: total includes all copies of this rooted tuple.
            unsafe { out.extend_tuple(tuple) };
        }
    }
    out.finish().into_word() as *const usize
}

/// Borrow immutable contents while normalizing bounds. As in CPython a
/// full forward slice of an exact tuple preserves its identity. A partial
/// slice owns only the selected fields, including nested tuple handles.
///
/// # Safety
/// The caller roots an initialized tuple and three optional integer bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_slice(
    tuple: *const Word,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Word {
    use crate::objects::sequences::SliceIndices;

    // SAFETY: the immutable descriptor and bounds remain live throughout.
    let desc = unsafe { descriptor(tuple) };
    // SAFETY: native tuple lengths fit isize and the operands are rooted.
    let indices = match unsafe { SliceIndices::new(desc.length, start, stop, step) } {
        Ok(indices) => indices,
        Err(err) => return err.returning(std::ptr::null()),
    };
    if indices.contiguous_range() == Some(0..desc.length)
        // SAFETY: the input tuple owns its descriptor.
        && unsafe { imre_record_is_exact_tuple(tuple) }
    {
        // SAFETY: transfer a fresh reference to the rooted immutable input.
        unsafe { imre_record_retain(tuple) };
        return tuple;
    }
    let mut out = match TupleBuilder::new(indices.len()) {
        Ok(builder) => builder,
        Err(err) => return err.returning(std::ptr::null()),
    };
    for i in indices {
        // SAFETY: normalized indices select live fields of the rooted tuple.
        // The new layout contains the kind of each independently acquired field.
        unsafe {
            let kind = WordKind::new(*desc.kinds.add(i));
            out.push(kind.acquire(kind.read_record_field(tuple.add(i))));
        }
    }
    out.finish().into_word() as *const Word
}

/// # Safety
/// The caller roots two initialized native tuples until the result is returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_concat(
    left: *const usize,
    right: *const usize,
) -> *const usize {
    // SAFETY: both records own immutable descriptors.
    let (a, b) = unsafe { (descriptor(left).length, descriptor(right).length) };
    for (len, other) in [(a, right), (b, left)] {
        // SAFETY: an empty operand permits reusing an exact tuple.
        if len == 0 && unsafe { imre_record_is_exact_tuple(other) } {
            // SAFETY: acquire the result while the input root is live.
            unsafe { imre_record_retain(other) };
            return other;
        }
    }
    let Some(total) = a.checked_add(b) else {
        return Error::allocation().returning(std::ptr::null());
    };
    let mut out = match TupleBuilder::new(total) {
        Ok(builder) => builder,
        Err(err) => return err.returning(std::ptr::null()),
    };
    // SAFETY: total includes all fields of both rooted tuples.
    unsafe {
        out.extend_tuple(left);
        out.extend_tuple(right);
    }
    out.finish().into_word() as *const usize
}

/// The empty exact tuple has one Python identity across modules and
/// representations. The address is only for identity tests and id().
///
/// # Safety
/// The caller roots the initialized tuple. Never dereference, release or
/// retain the result as a record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_identity_address(tuple: *const usize) -> *const usize {
    static EMPTY: usize = 0;
    // SAFETY: the rooted tuple owns its immutable descriptor and metadata.
    if unsafe { descriptor(tuple).length == 0 && imre_record_is_exact_tuple(tuple) } {
        &raw const EMPTY
    } else {
        tuple
    }
}

/// # Safety
/// The caller roots an initialized native tuple.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_len(tuple: *const Word) -> Word {
    // SAFETY: no tuple mutation or destruction can overlap the length read.
    Int::from_usize(unsafe { descriptor(tuple) }.len()).into_raw()
}

/// Borrow the flat tagged words of a homogeneous native tuple-compatible record.
///
/// # Safety
/// The caller roots an initialized native tuple or namedtuple record whose every visible field
/// is a canonical integer and whose descriptor length matches the initialized payload.
unsafe fn int_tuple_fields<'a>(tuple: *const Word) -> &'a [Int] {
    // SAFETY: integer record fields have the same transparent word layout as Int.
    unsafe { std::slice::from_raw_parts(tuple.cast::<Int>(), descriptor(tuple).len()) }
}

/// Find the left insertion point in a native integer tuple-compatible record.
///
/// # Safety
/// The caller roots the homogeneous tuple-compatible record and the canonical integer needle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_bisect_left(tuple: *const Word, needle: Word) -> Word {
    // SAFETY: exact integer comparison neither invokes user code nor mutates the rooted tuple.
    let index =
        unsafe { crate::bisect_ints::<true>(int_tuple_fields(tuple), &Int::borrow(needle)) };
    ((index as Word) << 1) | 1
}

/// Find the right insertion point in a native integer tuple-compatible record.
///
/// # Safety
/// The caller roots the homogeneous tuple-compatible record and the canonical integer needle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_bisect_right(tuple: *const Word, needle: Word) -> Word {
    // SAFETY: exact integer comparison neither invokes user code nor mutates the rooted tuple.
    let index =
        unsafe { crate::bisect_ints::<false>(int_tuple_fields(tuple), &Int::borrow(needle)) };
    ((index as Word) << 1) | 1
}

unsafe fn tuple_bisect_bounds<const LEFT: bool>(
    tuple: *const Word,
    needle: Word,
    lo: Word,
    hi: Word,
) -> crate::Result<Word> {
    // SAFETY: the ABI caller roots all four operands throughout this nonreentrant read.
    unsafe {
        let (lo, hi) = crate::bisect_indices(&Int::borrow(lo), &Int::borrow(hi))?;
        crate::bisect_ints_bounds::<LEFT>(
            int_tuple_fields(tuple),
            &Int::borrow(needle),
            lo,
            hi,
            "tuple index out of range",
        )
    }
}

/// Search a bounded native integer tuple-compatible record using the left insertion rule.
///
/// # Safety
/// The caller roots the homogeneous tuple-compatible record and all three canonical integer words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_bisect_left_bounds(
    tuple: *const Word,
    needle: Word,
    lo: Word,
    hi: Word,
) -> Word {
    // SAFETY: the ABI contract roots the inputs, and exact integer comparisons cannot reenter.
    crate::finish(
        unsafe { tuple_bisect_bounds::<true>(tuple, needle, lo, hi) },
        0,
    )
}

/// Search a bounded native integer tuple-compatible record using the right insertion rule.
///
/// # Safety
/// The caller roots the homogeneous tuple-compatible record and all three canonical integer words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_bisect_right_bounds(
    tuple: *const Word,
    needle: Word,
    lo: Word,
    hi: Word,
) -> Word {
    // SAFETY: the ABI contract roots the inputs, and exact integer comparisons cannot reenter.
    crate::finish(
        unsafe { tuple_bisect_bounds::<false>(tuple, needle, lo, hi) },
        0,
    )
}

/// # Safety
/// Tuple and index remain rooted. Return one owned word of the statically proven kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_get(tuple: *const Word, index: Word) -> Word {
    // SAFETY: both input roots are valid throughout the lookup.
    unsafe {
        let desc = descriptor(tuple);
        let Ok(i) = crate::decode_index(&Int::borrow(index)) else {
            return Error::new(
                Kind::IndexError,
                "cannot fit 'int' into an index-sized integer",
            )
            .returning(0);
        };
        let Ok(i) = crate::index(i, desc.len()) else {
            return Error::new(Kind::IndexError, "tuple index out of range").returning(0);
        };
        let kind = WordKind::new(*desc.kinds.add(i));
        kind.acquire(kind.read_record_field(tuple.add(i)))
            .into_word()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_observed_tuple_cache_transfers_only_its_layout_to_a_fresh_result() {
        let kind = WordKind::new(2);
        let zero = Int::small(0).unwrap().into_raw();
        let first = Int::small(17).unwrap().into_raw();
        let second = Int::small(23).unwrap().into_raw();
        let mut builder = TupleBuilder::new(1).ok().unwrap();
        // SAFETY: the integers are immediate; every record owner is released once.
        unsafe {
            builder.push(kind.acquire(first));
            let original = builder.finish();
            let payload = original.word as *const Word;
            let observer = weak::WeakRecord::new(payload);
            assert_eq!(imre_tuple_get(payload, zero), first);
            let copy = imre_record_try_cached_result(payload);
            assert!(!copy.is_null());
            assert_ne!(payload, copy.cast_const());
            kind.acquire(second).initialize_record_field(copy);
            assert_eq!(imre_tuple_get(payload, zero), first);
            drop(original);
            assert!(!observer.is_live());
            assert!(observer.upgrade().is_none());
            assert_eq!(imre_tuple_get(copy, zero), second);
            assert_eq!(imre_tuple_len(copy), Int::small(1).unwrap().into_raw());
            imre_record_release(copy);
        }
    }

    #[test]
    fn discarding_an_unfinished_display_releases_its_captured_values() {
        let text = crate::StrOwner::new(crate::Str::from("earlier field"));
        // SAFETY: the new display owns one reference; text roots the exact
        // input representation until each successful push retains it.
        unsafe {
            let buffer = crate::ObjectOwner::from_raw(imre_tuple_buffer_new());
            for _ in 0..3 {
                assert_eq!(
                    imre_tuple_buffer_push(
                        crate::ObjectOwner::as_ptr(&buffer),
                        3,
                        crate::StrOwner::as_ptr(&text) as Word
                    ),
                    1
                );
            }
            assert_eq!(crate::StrOwner::strong_count(&text), 4);
            drop(buffer);
        }
        assert_eq!(crate::StrOwner::strong_count(&text), 1);
    }

    #[test]
    fn wide_nested_tuple_releases_its_descriptor_after_the_last_field() {
        let text = crate::StrOwner::new(crate::Str::from("shared"));
        let mut outer = TupleBuilder::new(96).ok().unwrap();
        for _ in 0..96 {
            let mut child = TupleBuilder::new(1).ok().unwrap();
            // SAFETY: the shared string roots this exact representation.
            child.push(unsafe { WordKind::new(3).acquire(crate::StrOwner::as_ptr(&text) as Word) });
            outer.push(child.finish());
        }
        let tuple = outer.finish();
        // SAFETY: the published tuple owns its dynamic layout. Acquire a
        // temporary reference to create the observer without consuming its owner.
        let layout = unsafe {
            let header = &*(tuple.word as *const Word).cast::<Header>().sub(1);
            let layout = header.tuple_layout().unwrap();
            Rc::increment_strong_count(layout);
            let owner = Rc::from_raw(layout);
            Rc::downgrade(&owner)
        };
        assert_eq!(crate::StrOwner::strong_count(&text), 97);
        drop(tuple);
        assert_eq!(crate::StrOwner::strong_count(&text), 1);
        assert!(layout.upgrade().is_none());
    }
}
