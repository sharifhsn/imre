//! Fixed native records with a compact header and compiler-described payload.
use crate::Word;

use crate::{StrOwner, shared::Shared};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, RefCell, UnsafeCell};
use std::rc::Rc;

use super::{Object, fail, words::WordKind};

mod cycles;
pub(super) mod strings;
pub(super) mod tuples;
mod typed_attributes;
pub(super) mod weak;
mod wrappers;

// Keep the first queue block available even when destruction cannot allocate.
type ReleaseQueue = RefCell<smallvec::SmallVec<[Release; 4]>>;

enum Release {
    Fields(*const Word, usize),
    Record(*const Word),
    Object(crate::ObjectOwner),
    Sequence(WordKind, Vec<Word>),
    Table(Box<dyn super::mappings::ReleaseEntries>, usize),
}

thread_local! {
    // The outer release owns the queue on its stack. This slot has no TLS
    // destructor, so records can also be released during thread teardown.
    static PENDING_RELEASES: Cell<*const ReleaseQueue> = const { Cell::new(std::ptr::null()) };
}

/// Compiler-emitted immutable metadata; every field occupies one eight-byte word.
/// The descriptor and its kind array must outlive every allocation using them.
// align(8): tuple layout pointers carry LAYOUT_TAG in their low bits.
#[repr(C, align(8))]
pub struct RecordDescriptor {
    pub length: Word,
    pub kinds: *const u32,
    /// Null for internal records without user-visible value operations.
    pub semantics: *const RecordSemantics,
}

/// Kinds are zero for a class instance, one for a tuple, two for a ModuleSpec,
/// three for a Python function with a wrapper link and four for a class object.
/// Flags select generated equality and representation.
/// All strings are immutable UTF-8 byte slices.
#[repr(C)]
pub struct RecordSemantics {
    pub kind: u32,
    pub flags: u32,
    pub name: *const u8,
    pub name_len: Word,
    pub qualified_name: *const u8,
    pub qualified_name_len: Word,
    pub fields: *const RecordField,
}

type TextFunction = unsafe extern "C" fn(*const Word) -> *const crate::Str;

/// Bit 8 enables the original checked repr slot. Bit 9 adds a str slot after
/// it, leaving the repr slot empty for classes that only implement str.
#[repr(C)]
struct ClassRepr {
    semantics: RecordSemantics,
    repr: Option<TextFunction>,
}

#[repr(C)]
struct ClassStr {
    prefix: ClassRepr,
    text: TextFunction,
}

#[derive(Clone, Copy)]
pub(super) struct TextMethod {
    function: TextFunction,
    consumes_self: bool,
}

impl TextMethod {
    /// The receiver must be an owner of a record compatible with this method.
    pub(super) unsafe fn call(self, receiver: super::words::OwnedWord) -> *const crate::Str {
        let word = if self.consumes_self {
            receiver.into_word()
        } else {
            receiver.word
        };
        // SAFETY: the checked ABI either borrows self during the call or takes its owner.
        unsafe { (self.function)(word as *const Word) }
    }
}

/// A plain Python tuple; excludes named tuples, struct sequences, and private frames.
pub(super) const EXACT_TUPLE: u32 = 1 << 5;

impl RecordDescriptor {
    /// Field count. Generated code emits it as `i64`; it always fits `usize`.
    pub(crate) fn len(&self) -> usize {
        crate::usize_of(self.length)
    }

    /// Class and tuple records share storage but have distinct Python protocols.
    pub(super) fn class_semantics(&self) -> Option<&RecordSemantics> {
        // SAFETY: generated semantics are immutable and outlive the descriptor.
        unsafe { self.semantics.as_ref() }.filter(|s| s.kind == 0)
    }

    /// A named tuple can define display methods. Keep its tuple truth,
    /// comparison, iteration and field protocols separate from classes.
    fn display_semantics(&self) -> Option<&RecordSemantics> {
        // SAFETY: like class_semantics, the descriptor is immutable and rooted.
        unsafe { self.semantics.as_ref() }.filter(|s| matches!(s.kind, 0 | 1))
    }

    pub(super) fn repr_method(&self) -> Option<TextMethod> {
        let semantics = self.display_semantics()?;
        if semantics.flags & (1 << 8) == 0 {
            return None;
        }
        // SAFETY: bit 8 guarantees the repr slot regardless of later extensions.
        let function = unsafe { (*self.semantics.cast::<ClassRepr>()).repr }?;
        Some(TextMethod {
            function,
            consumes_self: semantics.flags & (1 << 7) != 0,
        })
    }

    pub(super) fn str_method(&self) -> Option<(TextMethod, bool)> {
        let semantics = self.display_semantics()?;
        if semantics.flags & (1 << 9) == 0 {
            return None;
        }
        // SAFETY: only complete, immutable ClassStr layouts carry bit 9.
        let function = unsafe { (*self.semantics.cast::<ClassStr>()).text };
        let method = TextMethod {
            function,
            consumes_self: semantics.flags & (1 << 10) != 0,
        };
        // Bit 12 marks a method whose compiled body does not count its own frame.
        Some((method, semantics.flags & (1 << 12) != 0))
    }

    /// A declared but unsupported str still shadows the inherited repr fallback.
    pub(super) fn has_uncompiled_str(&self) -> bool {
        self.class_semantics()
            .is_some_and(|semantics| semantics.flags & (1 << 11) != 0)
    }

    /// Codegen units may own different descriptors for one Python class.
    pub(super) fn same_class(&self, other: &Self) -> bool {
        let Some((left, right)) = self.class_semantics().zip(other.class_semantics()) else {
            return false;
        };
        if std::ptr::eq(self, other) {
            return true;
        }
        if left.qualified_name_len == 0 || left.qualified_name_len != right.qualified_name_len {
            return false;
        }
        let len = crate::usize_of(left.qualified_name_len);
        // SAFETY: generated class descriptors root nonempty immutable UTF-8 identifiers.
        unsafe {
            std::slice::from_raw_parts(left.qualified_name, len)
                == std::slice::from_raw_parts(right.qualified_name, len)
        }
    }

    // Bit 3 is local to each semantic kind: classes can use inline value storage;
    // stat tuples instead own extra numeric fields after their visible elements.
    pub(super) fn is_value_struct(&self) -> bool {
        // SAFETY: the compiler emits immutable metadata for the lifetime of the program.
        unsafe {
            self.semantics
                .as_ref()
                .is_some_and(|s| s.kind == 0 && s.flags & 8 != 0)
        }
    }

    /// Only records with a pure TOML hash reserve an extra untraced cache word.
    pub(super) fn has_toml_hash(&self) -> bool {
        // SAFETY: every descriptor used by the runtime owns static metadata or null.
        unsafe { self.semantics.as_ref().is_some_and(|s| s.flags & 4 != 0) }
    }

    pub(super) fn hashed_record_key(&self) -> bool {
        // SAFETY: descriptors reference immutable metadata for the lifetime of the program.
        unsafe { self.semantics.as_ref() }.is_some_and(|s| s.kind == 1 && s.flags & (1 << 16) != 0)
    }

    /// A closed class with object.__eq__ and object.__hash__. The
    /// descriptor is immutable, even while a key's fields are edited.
    pub(super) fn identity_key(&self) -> bool {
        // SAFETY: generated semantics are static or null.
        unsafe { self.semantics.as_ref() }.is_some_and(|s| s.kind == 0 && s.flags & (1 << 15) != 0)
    }

    pub(super) fn has_time_zone(&self) -> bool {
        // SAFETY: generated record semantics outlive the descriptor.
        unsafe { self.semantics.as_ref() }.is_some_and(|s| s.kind == 1 && s.flags & 16 != 0)
    }

    fn allocated_words(&self) -> usize {
        // These struct-sequence attributes contain only raw numbers. They are
        // neither Python tuple elements nor owners to be visited during release.
        // SAFETY: a non-null semantics pointer refers to the descriptor's permanent metadata.
        let stat_words = if unsafe { self.semantics.as_ref() }
            .is_some_and(|s| s.kind == 1 && s.flags & 8 != 0)
        {
            super::os::stat_result::EXTRA_WORDS
        } else {
            0
        };
        crate::usize_of(self.length)
            .checked_add(
                usize::from(self.has_toml_hash())
                    + stat_words
                    + 2 * usize::from(self.has_time_zone()),
            )
            .unwrap_or_else(|| fail("MemoryError", "record allocation is too large"))
    }
}

#[repr(C)]
pub struct RecordField {
    pub name: *const u8,
    pub name_len: Word,
    /// Bit zero includes the field in equality; bit one includes it in generated
    /// repr; bit two marks a string containing the complete record repr.
    /// Bit three identifies a strong edge in a traced record component.
    pub flags: u32,
}

#[repr(C)]
struct Header {
    references: Cell<Word>,
    /// Descriptor (untagged), shared block (bit 0), weak anchor (bit 1),
    /// or owned tuple layout (bit 2). An anchor retains the original tagged layout.
    descriptor: Cell<*const RecordDescriptor>,
}

// Keep the reference-count slot used by llvm/shared_record.ll at payload[-2].
const _: () = assert!(size_of::<Header>() == 16 && align_of::<Header>() == 8);
const _: () = assert!(std::mem::offset_of!(Header, references) == 0);

/// # Safety
/// `payload` is a rooted native record or a live read-only tuple probe.
pub(super) unsafe fn descriptor<'a>(payload: *const Word) -> &'a RecordDescriptor {
    // SAFETY: the immutable descriptor belongs to the live allocation's header.
    unsafe { (*payload.cast::<Header>().sub(1)).descriptor() }
}

/// Initialize a cache's writable public link and the policy copied by update_wrapper.
///
/// # Safety
/// The destination is an uninitialized five-word cache record and source is a rooted callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_callable_init_cache(
    destination: *mut Word,
    source: *const Word,
    capacity: i64,
    typed: u32,
) {
    // SAFETY: the cache owns source independently of the target it invokes.
    unsafe {
        debug_assert_eq!(descriptor(destination).length, 5);
        wrappers::write_wrapped(destination, source);
        if descriptor(source).length == 5 {
            destination.add(3).write(*source.add(3));
            destination.add(4).write(*source.add(4));
        } else {
            destination.add(3).write(capacity as Word);
            destination.add(4).write(typed as Word);
        }
    }
}

/// Read a cached callable's public maxsize or typed flag as a dictionary value.
///
/// # Safety
/// The owner roots a five-word cache callable. Its last two words contain
/// an immutable signed capacity and a boolean, in that order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_callable_cache_parameter(
    wrapper: *const Word,
    typed: u32,
) -> *const Object {
    use super::json::readonly::document::Value;
    // SAFETY: generated code verified the wrapper layout.
    let value = unsafe {
        if typed != 0 {
            Value::Bool(*wrapper.add(4) != 0)
        } else {
            let size = *wrapper.add(3) as i64;
            if size < 0 {
                Value::Null
            } else {
                Value::Integer(crate::Int::from_usize(size as usize))
            }
        }
    };
    crate::ObjectOwner::into_raw(value.object())
}

/// Checks the declared identity of a record, including across codegen units.
///
/// # Safety
/// Both arguments refer to live, compiler-described class layouts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_has_type(
    payload: *const Word,
    expected: *const RecordDescriptor,
) -> u32 {
    // SAFETY: the caller supplies a rooted class and an immutable class descriptor.
    unsafe { u32::from(descriptor(payload).same_class(&*expected)) }
}

/// Test the original record type even when a tuple annotation has erased its shape.
///
/// # Safety
/// The caller keeps the initialized record and its descriptor alive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_is_exact_tuple(tuple: *const Word) -> bool {
    // SAFETY: the live record owns its descriptor and the immutable semantics table.
    unsafe { descriptor(tuple).semantics.as_ref() }
        .is_some_and(|semantics| semantics.kind == 1 && semantics.flags & EXACT_TUPLE != 0)
}

/// Initializes caller-owned scratch for a tuple used only by a read-only lookup.
///
/// # Safety
/// `scratch` contains two header words followed by `descriptor.length` writable
/// words. The caller initializes and roots every field before probing. The
/// payload may be read and must never be retained or released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_probe(
    scratch: *mut Word,
    descriptor: *const RecordDescriptor,
) -> *mut Word {
    // SAFETY: the buffer is word-aligned and has space for this header and tuple.
    unsafe {
        let header = scratch.cast::<Header>();
        header.write(Header {
            references: Cell::new(0),
            descriptor: Cell::new(descriptor),
        });
        header.add(1).cast()
    }
}

impl Header {
    fn tuple_layout(&self) -> Option<*const tuples::TupleLayout> {
        let layout = self.layout_pointer();
        (layout.addr() & tuples::LAYOUT_TAG != 0)
            .then(|| layout.map_addr(|addr| addr & !tuples::LAYOUT_TAG).cast())
    }

    fn block(&self) -> Option<*const Block> {
        let layout = self.layout_pointer();
        if layout.addr() & 1 == 0 {
            return None;
        }
        // Each tagged pointer owns a live block. Removing its tag
        // recovers the original aligned pointer and its allocation provenance.
        Some(layout.map_addr(|addr| addr - 1).cast::<Block>())
    }

    fn descriptor(&self) -> &RecordDescriptor {
        // SAFETY: a tagged header roots its block until its last record owner drops.
        let layout = self.layout_pointer();
        let descriptor = if layout.addr() & 1 == 0 {
            layout.map_addr(|addr| addr & !tuples::LAYOUT_TAG)
        } else {
            // SAFETY: the untagged block is rooted for this record's lifetime.
            unsafe { (*layout.map_addr(|addr| addr - 1).cast::<Block>()).descriptor }
        };
        // SAFETY: both forms carry the original immutable compiler metadata.
        unsafe { &*descriptor }
    }
}

fn layout(length: usize) -> Layout {
    let size = length
        .checked_mul(size_of::<Word>())
        .and_then(|bytes| bytes.checked_add(size_of::<Header>()))
        .unwrap_or_else(|| fail("MemoryError", "record allocation is too large"));
    Layout::from_size_align(size, align_of::<Header>())
        .unwrap_or_else(|_| fail("MemoryError", "record allocation is too large"))
}

// Each surviving record pins at most 512 bytes of slots and one reference-counted header.
// Other records in the block release their field owners at their own last drop.
const BLOCK_WORDS: usize = 64;

#[repr(C)]
struct Block {
    descriptor: *const RecordDescriptor,
    slots: UnsafeCell<[Word; BLOCK_WORDS]>,
}

/// Hands out stable, independently owned records while decoding a typed array.
/// Each full block can outlive the decoder and every other block.
pub(super) struct RecordBatch<'a> {
    descriptor: &'a RecordDescriptor,
    words: usize,
    block: Option<Shared<Block>>,
    next: usize,
}

impl<'a> RecordBatch<'a> {
    /// Wide records with fewer than two slots per block use individual allocations.
    pub(super) fn new(descriptor: &'a RecordDescriptor) -> Option<Self> {
        // A traced layout needs a registered standalone allocation.
        if cycles::tracked(descriptor) {
            return None;
        }
        let words = layout(descriptor.allocated_words()).size() / size_of::<Word>();
        (words <= BLOCK_WORDS / 2).then_some(Self {
            descriptor,
            words,
            block: None,
            next: BLOCK_WORDS,
        })
    }

    pub(super) fn accepts(&self, descriptor: *const RecordDescriptor) -> bool {
        std::ptr::eq(self.descriptor, descriptor)
    }

    /// # Safety
    /// The descriptor must describe valid kinds and outlive all returned record owners.
    pub(super) unsafe fn allocate(&mut self) -> *mut Word {
        // SAFETY: the infallible caller provides the same descriptor as try_allocate.
        unsafe { self.try_allocate() }
            .unwrap_or_else(|_| handle_alloc_error(Layout::new::<Block>()))
    }

    unsafe fn try_allocate(&mut self) -> Result<*mut Word, std::alloc::AllocError> {
        if self.next + self.words > BLOCK_WORDS {
            self.block = Some(Shared::try_new(Block {
                descriptor: self.descriptor,
                slots: UnsafeCell::new([0; BLOCK_WORDS]),
            })?);
            self.next = 0;
        }
        let block = Shared::into_raw(self.block.as_ref().unwrap().clone());
        // SAFETY: the block's distinct, never-reused slots are aligned for headers
        // and payloads. This record owns the block reference stored in its tagged header.
        unsafe {
            let slot = (*block)
                .slots
                .get()
                .cast::<Word>()
                .add(self.next)
                .cast::<Header>();
            self.next += self.words;
            slot.write(Header {
                references: Cell::new(1),
                descriptor: Cell::new(block.cast::<RecordDescriptor>().map_addr(|addr| addr | 1)),
            });
            Ok(slot.add(1).cast())
        }
    }
}

/// Creates a record with all payload words zero. Scalar zero needs no cleanup;
/// reference-bearing zeros remain safe until their fields are initialized.
///
/// # Safety
/// The descriptor and its `length` valid kind entries must remain immutable and
/// live until all records using them are released; generated descriptors are
/// static. Generated code must initialize fields before
/// reading them, preserve each declared representation, and either exclude
/// heap cycles or identify their strong edges with static tracing metadata.
pub(crate) unsafe fn imre_record_new(descriptor: *const RecordDescriptor) -> *mut Word {
    // SAFETY: the caller supplies a live descriptor and its immutable field kinds.
    let record = unsafe { allocate_record(descriptor) };
    if record.is_null() {
        // SAFETY: the descriptor remains live after a failed allocation.
        handle_alloc_error(layout(unsafe { (*descriptor).allocated_words() }));
    }
    record
}

/// Returns null with MemoryError pending when the record allocation fails.
///
/// # Safety
/// The descriptor satisfies the same lifetime and field requirements as `imre_record_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_try_new(descriptor: *const RecordDescriptor) -> *mut Word {
    // SAFETY: the caller supplies a live descriptor and its immutable field kinds.
    checked_record_allocation(unsafe { allocate_record(descriptor) })
}

/// Allocate a record with the payload size calculated during compilation.
///
/// # Safety
/// The static descriptor has valid immutable fields and `words` equals its full allocation length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_try_new_sized(
    descriptor: *const RecordDescriptor,
    words: Word,
) -> *mut Word {
    let words = crate::usize_of(words);
    // SAFETY: the compiler supplies the complete payload size, including any private hash word.
    checked_record_allocation(unsafe { allocate_record_payload(&*descriptor, words) })
}

/// Translate a failed native allocation to the pending Python exception.
fn checked_record_allocation(record: *mut Word) -> *mut Word {
    if record.is_null() {
        super::exceptions::record_allocation_failed();
    }
    record
}

// A loop producing nested tuples visits several descriptors per iteration.
// A single cursor would leave a block pinned by each individual tuple.
struct TupleBatches {
    cursors: [Option<RecordBatch<'static>>; 4],
    next: usize,
}

thread_local! {
    static TUPLE_BATCHES: RefCell<TupleBatches> = const { RefCell::new(TupleBatches {
        cursors: [const { None }; 4],
        next: 0,
    }) };
}

/// Allocate a distinct tuple from a bounded block of stable record slots.
/// Surviving tuples keep their block alive and release their fields independently.
///
/// # Safety
/// The compiler supplies a static tuple descriptor. The caller initializes its
/// zeroed fields under the same ownership contract as `imre_record_try_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_batch_try_new(
    descriptor: *const RecordDescriptor,
) -> *mut Word {
    // SAFETY: compiler-owned literal descriptors remain live for the native module.
    let layout = unsafe { &*descriptor };
    let result = TUPLE_BATCHES.try_with(|cell| {
        let TupleBatches { cursors, next } = &mut *cell.borrow_mut();
        for batch in cursors.iter_mut().flatten() {
            if batch.accepts(descriptor) {
                // SAFETY: the matching static descriptor stays valid for every slot.
                return Some(unsafe { batch.try_allocate() });
            }
        }
        // Admit a layout on reuse. Even a loop cycling through more layouts
        // than fit here cannot waste a whole block on each cache miss.
        cursors[*next] = RecordBatch::new(layout);
        *next = (*next + 1) % cursors.len();
        None
    });
    match result {
        Ok(Some(Ok(record))) => record,
        Ok(Some(Err(_))) => {
            super::exceptions::record_allocation_failed();
            std::ptr::null_mut()
        }
        // SAFETY: the same live descriptor supports standalone allocation when
        // a layout is new, too wide or the thread-local cursors are unavailable.
        _ => unsafe { imre_record_try_new(descriptor) },
    }
}

/// Returns the module's canonical checked class, retaining its fixed class value
/// alongside the constructor entry on first materialization.
///
/// # Safety
/// The slot is initially null and exclusive to the module. The static layout
/// describes the adapter and a managed class-name word. The name is
/// borrowed from the module's literal pool for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_class_value(
    slot: *mut *mut Word,
    layout: *const RecordDescriptor,
    adapter: *const (),
    name: *const crate::Str,
) -> *mut Word {
    // SAFETY: the slot adopts the initial record owner. A successful first
    // allocation takes its own reference to the class before publication.
    unsafe {
        let mut class = *slot;
        if class.is_null() {
            class = imre_record_try_new(layout);
            if class.is_null() {
                return class;
            }
            class.write(adapter as Word);
            crate::imre_str_retain(name);
            class.add(1).cast::<*const crate::Str>().write(name);
            *slot = class;
        }
        imre_record_retain(class);
        class
    }
}

/// Shallow-copies a plain class instance without evaluating Python code.
///
/// # Safety
/// The caller roots a live record throughout the call. Its immutable descriptor
/// describes all public fields and any cached-property storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_shallow_copy(source: *const Word) -> *mut Word {
    // SAFETY: the original immutable layout meets the same contract.
    unsafe { shallow_copy_as(source, descriptor(source)) }
}

/// Copying a metadata row can change its registration without changing
/// the meaning of any payload word.
///
/// # Safety
/// The source is live and rooted, with the same length and field kinds
/// as the supplied descriptor, which must outlive the copy.
pub(super) unsafe fn shallow_copy_as(source: *const Word, layout: &RecordDescriptor) -> *mut Word {
    // SAFETY: the allocation helper reports MemoryError before we
    // acquire any field references. Both layouts describe these bytes.
    unsafe {
        debug_assert_eq!(layout.length, descriptor(source).length);
        debug_assert_eq!(layout.kinds, descriptor(source).kinds);
        let copy = imre_record_try_new(layout);
        if copy.is_null() {
            return copy;
        }
        let length = layout.len();
        for i in 0..length {
            let kind = WordKind::new(layout.kinds.add(i).read());
            // A cold cached property may carry a zero, uninitialized owner.
            kind.retain(kind.read_record_field(source.add(i)));
        }
        // Byte-copy the original scalar and pointer representations, including
        // their provenance. Private hash-cache storage starts cold in the copy.
        std::ptr::copy_nonoverlapping(source, copy, length);
        copy
    }
}

/// Returns a record with zeroed fields, or null on allocation failure.
///
/// # Safety
/// The immutable descriptor and all field kinds must outlive the returned record.
pub(super) unsafe fn allocate_record(descriptor: *const RecordDescriptor) -> *mut Word {
    // SAFETY: the caller provides immutable live metadata for this allocation.
    let descriptor_value = unsafe { &*descriptor };
    // Validate once before constructing an object whose destructor uses the kinds.
    for index in 0..descriptor_value.len() {
        // SAFETY: the descriptor promises this many initialized kind entries.
        WordKind::new(unsafe { descriptor_value.kinds.add(index).read() });
    }
    // SAFETY: all kind entries were checked and the descriptor outlives the record.
    unsafe { allocate_record_payload(descriptor_value, descriptor_value.allocated_words()) }
}

/// Initialize the header and zero the payload of a prevalidated record layout.
///
/// # Safety
/// The descriptor and its valid kinds outlive the allocation; `words` includes every trailing field.
unsafe fn allocate_record_payload(descriptor: &RecordDescriptor, words: usize) -> *mut Word {
    let allocation_layout = layout(words);
    // SAFETY: layout is nonzero and correctly aligned for the header and words.
    let allocation = unsafe { alloc(allocation_layout) };
    if allocation.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: the allocation has room for this header and its declared payload.
    unsafe {
        allocation.cast::<Header>().write(Header {
            references: Cell::new(1),
            descriptor: Cell::new(descriptor),
        });
        // Only the payload needs zeroing for partial-field cleanup. The ordinary
        // allocation can reuse a freed small record without clearing its header.
        let payload = allocation.add(size_of::<Header>()).cast::<Word>();
        payload.write_bytes(0, words);
        if cycles::tracked(descriptor) && !cycles::register(payload) {
            // No owners have been installed. The caller handles allocation failure.
            dealloc(allocation, allocation_layout);
            return std::ptr::null_mut();
        }
        payload
    }
}

/// # Safety
/// `payload` is null or a live native record payload, used only
/// by its execution thread. No reference into its storage may span mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_retain(payload: *const Word) {
    if payload.is_null() {
        return;
    }
    // SAFETY: every payload immediately follows its own live Header.
    let header = unsafe { &*payload.cast::<Header>().sub(1) };
    let next = header
        .references
        .get()
        .checked_add(1)
        .unwrap_or_else(|| fail("SystemError", "record reference count overflow"));
    header.references.set(next);
}

/// Acquires the next private iterator result, reusing its cache only when no
/// earlier yielded tuple still aliases it. A shared cache remains unchanged;
/// the returned fresh record starts with cleanup-safe zero fields instead.
/// Returns null with MemoryError pending if allocation fails.
///
/// # Safety
/// `payload` is the live, fully rooted cache record on its execution thread.
/// The caller borrows it without adding a temporary owner before this call.
/// Before publishing the returned owner, initialize every field to its declared
/// representation. A reused record may be mutated only through this result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_try_cached_result(payload: *const Word) -> *mut Word {
    // SAFETY: the caller roots this cache and its immutable descriptor.
    let header = unsafe { &*payload.cast::<Header>().sub(1) };
    if header.references.get() == 1 && !header.has_weak_anchor() {
        header.references.set(2);
        payload.cast_mut()
    } else {
        // SAFETY: a fresh record uses the cache's static descriptor; it does not
        // expose or mutate any existing tuple's observable field values.
        unsafe {
            let next = imre_record_try_new(header.descriptor());
            if let Some(layout) = header.tuple_layout()
                && !next.is_null()
            {
                Rc::increment_strong_count(layout);
                // The new record shares its immutable layout, not the cache's identity.
                (*next.cast::<Header>().sub(1))
                    .descriptor
                    .set(header.layout_pointer());
            }
            next
        }
    }
}

/// Consumes a record owner, releasing initialized fields only on the final drop.
/// This also handles constructors interrupted after any subset of field writes.
///
/// # Safety
/// `payload` is null or transfers one live record owner on its execution thread.
/// The compiler preserves field kinds, the ownership plan and descriptor lifetime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_release(payload: *const Word) {
    if payload.is_null() {
        return;
    }
    // SAFETY: the caller transfers a live record. An active queue may
    // contain siblings that must release before this owner.
    if !unsafe { release_in_place(payload, PENDING_RELEASES.get().is_null()) } {
        release(Release::Record(payload));
    }
}

/// Consume an owner only when no recursive work is needed.
#[inline]
unsafe fn release_in_place(payload: *const Word, first: bool) -> bool {
    // SAFETY: the caller transfers a live owner to the record after this header.
    let header = unsafe { &*payload.cast::<Header>().sub(1) };
    let count = header.references.get();
    // A function's last external owner can expose a cycle.
    if first && count > 1 && (count > 2 || !wrappers::is_function(header.descriptor())) {
        header.references.set(count - 1);
        return true;
    }
    // SAFETY: a sole owner without weak observers or resource-bearing
    // fields cannot be reached by any queued sibling or invoke callbacks.
    count == 1 && unsafe { release_scalar_record(payload) }
}

/// A container can start an acyclic release traversal without a record root.
pub(super) fn release_object_word(object: crate::ObjectOwner) {
    release(Release::Object(object));
}

/// Transfers the sequence's existing heap buffer and all of its owned words.
pub(super) fn release_sequence_words(kind: WordKind, values: Vec<Word>) {
    release(Release::Sequence(kind, values));
}

pub(super) fn release_table(table: Box<dyn super::mappings::ReleaseEntries>) {
    release(Release::Table(table, 0));
}

/// Drain nested owners in destruction order without capturing the root owner in a closure.
#[inline(never)]
fn release(owner: Release) {
    // SAFETY: a non-null pointer belongs to the enclosing release on this
    // thread. The C ABI cannot unwind, and the outer call clears the slot
    // before returning. No queue borrow spans a field release.
    if let Some(pending) = unsafe { PENDING_RELEASES.get().as_ref() } {
        pending.borrow_mut().push(owner);
        return;
    }
    if let Release::Object(object) = &owner
        && crate::ObjectOwner::strong_count(object) > 1
    {
        return;
    }
    let pending = ReleaseQueue::default();
    PENDING_RELEASES.set(&pending);
    let mut current = owner;
    loop {
        let siblings = pending.borrow().len();
        match current {
            // SAFETY: each entry transfers one live owner of this record.
            Release::Record(record) => unsafe { release_record_owner(record, &pending) },
            // SAFETY: an unfinished frame owns the standalone allocation and remaining fields.
            Release::Fields(record, next) => unsafe {
                release_standalone_fields(record, next, &pending);
            },
            Release::Object(object) => super::release_object_owner(object),
            Release::Table(mut table, mut next) => {
                if table.release_next(&mut next) {
                    pending.borrow_mut().push(Release::Table(table, next));
                }
            }
            Release::Sequence(kind, values) => release_sequence_batch(kind, values, &pending),
        }
        let mut pending = pending.borrow_mut();
        // Children were enqueued in field or container order. Finish this
        // subtree in that order before resuming the outstanding siblings.
        pending[siblings..].reverse();
        let Some(next) = pending.pop() else { break };
        current = next;
    }
    PENDING_RELEASES.set(std::ptr::null());
}

/// # Safety
/// The caller transfers one live record owner on its execution thread.
unsafe fn release_record_owner(payload: *const Word, pending: &ReleaseQueue) {
    // SAFETY: the payload follows its live header, and this thread owns access.
    let header = unsafe { &*payload.cast::<Header>().sub(1) };
    let count = header.references.get();
    if count == 0 {
        fail("SystemError", "record owner released twice");
    }
    header.references.set(count - 1);
    if count != 1 {
        if count == 2 && wrappers::is_function(header.descriptor()) {
            // SAFETY: the remaining owner roots this marked function. Every
            // traversed edge independently owns its target on this thread.
            unsafe { wrappers::release_unowned_cycle(payload) };
        }
        return;
    }
    if cycles::tracked(header.descriptor()) {
        cycles::unregister(payload);
    }
    header.drop_weak_anchor();
    // SAFETY: metadata remains immutable and live even while payloads are released.
    let descriptor = header.descriptor();
    if descriptor.has_time_zone() {
        // SAFETY: the last owner releases both optional attributes of this time tuple.
        unsafe { super::time::release_extras(payload) };
    }
    if let Some(block) = header.block() {
        // SAFETY: no live owner can reach this record now. Other records in
        // the block, and an active cursor, keep their own storage alive.
        unsafe {
            release_fields::<true>(payload, descriptor, 0..descriptor.len());
            Shared::decrement_strong_count(block);
        }
    } else {
        // SAFETY: the final owner transfers this standalone allocation and all its fields.
        unsafe { release_standalone_fields(payload, 0, pending) };
    }
}

/// Drop the sole owner of an unobserved scalar record in place. Weak
/// callbacks and nested owners require the ordered worklist.
unsafe fn release_scalar_record(payload: *const Word) -> bool {
    // SAFETY: the caller offers the final live owner with this header.
    let header = unsafe { &*payload.cast::<Header>().sub(1) };
    debug_assert_eq!(header.references.get(), 1);
    let descriptor = header.descriptor();
    // SAFETY: this record roots its immutable layout and semantic metadata.
    if !unsafe { descriptor.semantics.as_ref() }
        .is_some_and(|s| s.kind <= 1 && s.flags & (1 << 6) != 0)
    {
        return false;
    }
    if header.has_weak_anchor() {
        return false;
    }
    header.references.set(0);
    // SAFETY: scalar fields cannot queue children or run callbacks. A shared
    // batch owns the inline payload, while a standalone record owns its layout.
    unsafe {
        if let Some(block) = header.block() {
            release_fields::<true>(payload, descriptor, 0..descriptor.len());
            Shared::decrement_strong_count(block);
        } else {
            release_fields::<false>(payload, descriptor, 0..descriptor.len());
            free_standalone(payload, descriptor);
        }
    }
    true
}

/// Leaves room for a continuation when the remaining owners do not fit.
fn release_batch_len(remaining: usize, room: usize) -> usize {
    let available = if remaining <= room {
        room
    } else {
        room.saturating_sub(1)
    };
    remaining.min(available.clamp(1, 32))
}

/// Transfers a bounded tail of sequence owners in their original pop order.
fn release_sequence_batch(kind: WordKind, mut values: Vec<Word>, pending: &ReleaseQueue) {
    if matches!(kind.base(), 6 | 14) {
        // List destruction proceeds from the last element to the first.
        // Stop before any owner whose children must precede its siblings.
        while let Some(&word) = values.last() {
            // SAFETY: a nonzero word owns a record until the matching pop.
            if word != 0 && !unsafe { release_in_place(word as *const Word, true) } {
                break;
            }
            values.pop();
        }
        if values.is_empty() {
            return;
        }
    }
    if matches!(kind.base(), 5 | 6 | 14) {
        let mut queue = pending.borrow_mut();
        let count = release_batch_len(values.len(), queue.capacity() - queue.len());
        let start = values.len() - count;
        for word in values.drain(start..).rev().filter(|&word| word != 0) {
            let owner = if kind.base() == 5 {
                // SAFETY: each nonnull word transfers one object owner into the queue.
                Release::Object(unsafe { crate::ObjectOwner::from_raw(word as *const Object) })
            } else {
                Release::Record(word as *const Word)
            };
            queue.push(owner);
        }
    } else if let Some(word) = values.pop() {
        // Other kinds can drop a child immediately. Finish it before the next word.
        // SAFETY: the sequence transferred this independently owned word.
        unsafe { kind.release(word) };
    }
    if !values.is_empty() {
        pending.borrow_mut().push(Release::Sequence(kind, values));
    }
}

unsafe fn release_standalone_fields(payload: *const Word, mut next: usize, pending: &ReleaseQueue) {
    // SAFETY: this record owns its descriptor until its final field is released.
    // Keep the borrow local so it ends before the last tuple layout owner drops.
    let descriptor = unsafe { descriptor(payload) };
    let (siblings, room) = {
        let queue = pending.borrow();
        (queue.len(), queue.capacity() - queue.len())
    };
    let length = descriptor.len();
    while next < length {
        let end = next + release_batch_len(length - next, room);
        // SAFETY: this frame owns the untouched fields starting at next.
        unsafe { release_fields::<false>(payload, descriptor, next..end) };
        next = end;
        if next < length && pending.borrow().len() > siblings {
            pending.borrow_mut().push(Release::Fields(payload, next));
            return;
        }
    }
    // SAFETY: the final field has transferred its owner.
    unsafe { free_standalone(payload, descriptor) };
}

/// Deallocate a standalone record after its last field has transferred ownership.
unsafe fn free_standalone(payload: *const Word, descriptor: &RecordDescriptor) {
    // SAFETY: every field has transferred its owner and the constructor used this layout.
    unsafe {
        let size = size_of::<Header>() + descriptor.allocated_words() * size_of::<Word>();
        let layout = Layout::from_size_align_unchecked(size, align_of::<Header>());
        let header = payload.cast::<Header>().sub(1);
        // A suspended field-release frame still needs its tuple descriptor.
        // Transfer its owner only after the last field has been visited.
        let tuple_layout = (*header).tuple_layout();
        dealloc(header.cast_mut().cast(), layout);
        if let Some(tuple_layout) = tuple_layout {
            Rc::decrement_strong_count(tuple_layout);
        }
    }
}

/// The caller transfers the final record's fields with their original descriptor.
unsafe fn release_fields<const PACKED: bool>(
    payload: *const Word,
    descriptor: &RecordDescriptor,
    fields: std::ops::Range<usize>,
) {
    // Dataclass fields release in definition order. Tuples release their last
    // element first. Both kinds use the same native record layout.
    // SAFETY: semantic metadata, when present, lives as long as the descriptor.
    let is_tuple = unsafe { descriptor.semantics.as_ref() }.is_some_and(|value| value.kind == 1);
    // Leading shared children can drop one owner in place. Once a field
    // can queue work, delay all later children until that subtree finishes.
    let mut first = true;
    for field in fields {
        let index = if is_tuple {
            crate::usize_of(descriptor.length) - 1 - field
        } else {
            field
        };
        // SAFETY: each nonzero owning word transfers the field's final reference.
        unsafe {
            let kind = WordKind::new(descriptor.kinds.add(index).read());
            if kind.is_bitwise_copy() {
                continue;
            }
            let word = kind.read_record_field(payload.add(index));
            if word == 0 {
                continue;
            }
            match kind.base() {
                2 => drop(crate::Int(word)),
                3 if PACKED => strings::release(StrOwner::from_raw(word as *const crate::Str)),
                3 | 11 => StrOwner::decrement_strong_count(word as *const crate::Str),
                6 => {
                    let child = word as *const Word;
                    if !release_in_place(child, first) {
                        first = false;
                        release(Release::Record(child));
                    }
                }
                _ => {
                    first = false;
                    kind.release(word);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{Kind, imre_error_set, imre_error_take, imre_exception_new};
    use crate::objects::{imre_object_release, imre_seq_new};
    use crate::shared::Shared;
    use crate::{Int, Str, imre_list_new};
    use num_bigint::BigInt;

    #[test]
    fn batched_tuples_have_distinct_addresses_and_independent_fields() {
        fn layout<const N: usize>() -> &'static RecordDescriptor {
            const {
                &RecordDescriptor {
                    length: N,
                    kinds: [3; N].as_ptr(),
                    semantics: std::ptr::null(),
                }
            }
        }
        // SAFETY: the static layouts contain only string fields. Every
        // successfully allocated record is released exactly once.
        unsafe {
            let standalone = imre_tuple_batch_try_new(layout::<2>());
            assert!(!standalone.is_null());
            assert!((*standalone.cast::<Header>().sub(1)).block().is_none());
            imre_record_release(standalone);
            let first = imre_tuple_batch_try_new(layout::<2>());
            assert!(!first.is_null());
            let block = (*first.cast::<Header>().sub(1)).block().unwrap();
            imre_record_release(imre_tuple_batch_try_new(layout::<3>()));
            let second = imre_tuple_batch_try_new(layout::<2>());
            assert!(!second.is_null());
            assert_eq!((*second.cast::<Header>().sub(1)).block(), Some(block));
            imre_record_release(second);
            let text = StrOwner::new(Str::new("retained across blocks"));
            let weak = StrOwner::downgrade(&text);
            replace(first, 0, StrOwner::as_ptr(&text) as Word, 3);
            drop(text);
            for _ in 0..100 {
                let next = imre_tuple_batch_try_new(layout::<2>());
                assert!(!next.is_null());
                assert_ne!(first, next);
                assert_eq!(*next, 0);
                imre_record_release(next);
            }
            let other = imre_tuple_batch_try_new(layout::<3>());
            assert!(!other.is_null());
            assert_ne!(first, other);
            // Evict the cursor with its first record still rooted.
            for layout in [layout::<4>(), layout::<5>(), layout::<6>(), layout::<7>()] {
                imre_record_release(imre_tuple_batch_try_new(layout));
            }
            assert_eq!(weak.strong_count(), 1);
            imre_record_release(first);
            assert_eq!(weak.strong_count(), 0);
            imre_record_release(other);
        }
    }

    pub(super) unsafe fn replace(record: *mut Word, field: usize, word: Word, kind: u32) {
        let kind = WordKind::new(kind);
        // SAFETY: tests provide exact descriptors and rooted values. Match the
        // generated acquire/store/release sequence, including self-assignment.
        unsafe {
            let new = kind.acquire(word);
            let field = record.add(field);
            let old = kind.read_record_field(field);
            let word = new.into_word();
            // Match generated pointer stores, so destruction must preserve their
            // provenance instead of treating every field as stored integer bits.
            if matches!(kind.raw(), 3..=6) {
                field.cast::<*const ()>().write(word as *const ());
            } else {
                field.write(word);
            }
            kind.release(old);
        }
    }

    #[test]
    fn class_inline_storage_and_stat_tail_use_their_own_semantic_kind() {
        fn layout(kind: u32) -> (bool, usize) {
            let semantics = RecordSemantics {
                kind,
                flags: 8,
                name: std::ptr::null(),
                name_len: 0,
                qualified_name: std::ptr::null(),
                qualified_name_len: 0,
                fields: std::ptr::null(),
            };
            let descriptor = RecordDescriptor {
                length: 10,
                kinds: std::ptr::null(),
                semantics: &semantics,
            };
            (descriptor.is_value_struct(), descriptor.allocated_words())
        }
        assert_eq!(layout(0), (true, 10));
        assert_eq!(
            layout(1),
            (false, 10 + super::super::os::stat_result::EXTRA_WORDS)
        );
    }

    #[test]
    fn sequence_batches_preserve_reverse_order_across_null_words() {
        let kinds = [3];
        let descriptor = RecordDescriptor {
            length: 1,
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let text = StrOwner::new(Str::from("shared field"));
        let semantics = RecordSemantics {
            kind: 0,
            flags: 1 << 6,
            name: std::ptr::null(),
            name_len: 0,
            qualified_name: std::ptr::null(),
            qualified_name_len: 0,
            fields: std::ptr::null(),
        };
        let scalar = RecordDescriptor {
            semantics: &semantics,
            ..descriptor
        };
        let new_record = |shape: &RecordDescriptor| {
            // SAFETY: each record takes one string owner and both layouts outlive the queue.
            unsafe {
                let record = imre_record_new(shape);
                record.write(StrOwner::into_raw(text.clone()) as Word);
                record
            }
        };
        let mut words = Vec::new();
        for _ in 0..7 {
            words.push(new_record(&descriptor) as Word);
        }
        let observed = new_record(&scalar);
        // SAFETY: the record remains rooted until its queued owner is released.
        let observer = unsafe { weak::imre_weak_proxy_new(observed, false) };
        let (last, previous) = (observed as Word, words[6]);
        words.extend([0, last]);
        let shared = new_record(&scalar);
        // SAFETY: keep one independent owner after the sequence releases its tail.
        unsafe { imre_record_retain(shared) };
        // SAFETY: each probe offers one live owner. Neither an observed
        // target nor a shared child after an earlier sibling may skip the queue.
        unsafe {
            assert!(!release_in_place(observed, true));
            assert!(!release_in_place(shared, false));
            assert!(release_in_place(new_record(&scalar), false));
        }
        words.extend([shared as usize, new_record(&scalar) as usize]);
        let kind = WordKind::new(6 | crate::objects::words::NULLABLE);
        let queue = ReleaseQueue::default();
        release_sequence_batch(kind, words, &queue);
        let entries = queue.into_inner();
        assert!(matches!(entries.as_slice(),
            [Release::Record(a), Release::Record(b), Release::Sequence(k, rest)]
                if *a as Word == last && *b as Word == previous && *k == kind && rest.len() == 6
        ));
        for entry in entries {
            release(entry);
        }
        assert_eq!(StrOwner::strong_count(&text), 2);
        // SAFETY: the retained record and the weak proxy each have one remaining owner.
        unsafe {
            imre_record_release(shared);
            imre_object_release(observer);
        }
        assert_eq!(StrOwner::strong_count(&text), 1);
    }

    #[test]
    fn sequence_batches_transfer_shared_object_owners() {
        let object = crate::objects::Words::new(5).into_object();
        let kind = WordKind::new(5 | crate::objects::words::NULLABLE);
        let words = (0..100)
            .map(|i| {
                if i % 3 == 0 {
                    0
                } else {
                    crate::ObjectOwner::into_raw(object.clone()) as Word
                }
            })
            .collect();
        release_sequence_words(kind, words);
        assert_eq!(crate::ObjectOwner::strong_count(&object), 1);
    }

    #[test]
    fn deep_object_only_lists_release_every_owner_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut root = crate::objects::Words::new(5).into_object();
                let leaf = crate::ObjectOwner::downgrade(&root);
                for _ in 0..20_000 {
                    let mut parent = crate::objects::Words::new(5);
                    parent
                        .values
                        .push(crate::ObjectOwner::into_raw(root) as Word);
                    root = parent.into_object();
                }
                drop(root);
                assert!(leaf.upgrade().is_none());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn deep_record_chains_release_iteratively_and_preserve_shared_children() {
        let record_kind = [6];
        let descriptor = RecordDescriptor {
            length: 1,
            kinds: record_kind.as_ptr(),
            semantics: std::ptr::null(),
        };
        let string_kind = [3];
        let leaf_descriptor = RecordDescriptor {
            length: 1,
            kinds: string_kind.as_ptr(),
            semantics: std::ptr::null(),
        };
        let text = StrOwner::new(Str::from("shared leaf"));
        // SAFETY: each new field receives one live owner of its declared kind.
        // Both descriptors outlive every release, including the saved leaf.
        unsafe {
            let leaf = imre_record_new(&leaf_descriptor);
            leaf.write(StrOwner::into_raw(text.clone()) as Word);
            imre_record_retain(leaf);
            let mut root = leaf;
            for _ in 0..50_000 {
                let parent = imre_record_new(&descriptor);
                parent.write(root as Word);
                root = parent;
            }
            imre_record_release(root);
            assert_eq!(StrOwner::strong_count(&text), 2);
            imre_record_release(leaf);
            assert_eq!(StrOwner::strong_count(&text), 1);
        }
    }

    #[test]
    fn records_can_be_released_from_thread_local_destructors() {
        struct ReleaseOnExit;
        impl Drop for ReleaseOnExit {
            fn drop(&mut self) {
                let kinds = [0];
                let descriptor = RecordDescriptor {
                    length: kinds.len(),
                    kinds: kinds.as_ptr(),
                    semantics: std::ptr::null(),
                };
                // SAFETY: the descriptor outlives the sole owner.
                unsafe { imre_record_release(imre_record_new(&descriptor)) };
            }
        }
        thread_local! { static ON_EXIT: ReleaseOnExit = const { ReleaseOnExit }; }
        std::thread::spawn(|| {
            ON_EXIT.with(|_| {});
            drop(ReleaseOnExit);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn compact_records_reclaim_partial_fields_without_disturbing_pending() {
        let kinds = [0, 1, 2, 3, 4, 5, 6, 258, 259, 260, 261, 262];
        let descriptor = RecordDescriptor {
            length: kinds.len(),
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let child_kinds = [3];
        let child_descriptor = RecordDescriptor {
            length: 1,
            kinds: child_kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        assert_eq!(layout(kinds.len()).size(), 16 + kinds.len() * 8);
        let text = StrOwner::new(Str::from("partial owned field"));
        let weak_text = StrOwner::downgrade(&text);
        let integer = crate::wide_owner(BigInt::from(1_u128 << 120));
        let weak_integer = Shared::downgrade(&integer);
        // SAFETY: metadata outlives all allocated records, every word has the
        // declared kind, and the parent/child ownership graph is acyclic.
        unsafe {
            let list = crate::ListOwner::from_raw(imre_list_new());
            let weak_list = crate::ListOwner::downgrade(&list);
            let object = crate::ObjectOwner::from_raw(imre_seq_new(2));
            let weak_object = crate::ObjectOwner::downgrade(&object);
            let child = imre_record_new(&child_descriptor);
            replace(child, 0, StrOwner::as_ptr(&text) as Word, 3);
            let record = imre_record_new(&descriptor);
            assert!((0..kinds.len()).all(|index| record.add(index).read() == 0));
            replace(record, 1, 1, 1);
            replace(record, 2, Shared::as_ptr(&integer) as Word, 2);
            replace(record, 3, StrOwner::as_ptr(&text) as Word, 3);
            replace(record, 4, crate::ListOwner::as_ptr(&list) as Word, 4);
            replace(record, 5, crate::ObjectOwner::as_ptr(&object) as Word, 5);
            replace(record, 6, child as Word, 6);
            // Nullable owning words remain absent; uninitialized regular owning
            // slots on a second record also require safe final cleanup.
            let unfinished = imre_record_new(&descriptor);
            imre_record_release(unfinished);
            imre_record_release(child);
            drop((text, integer, list, object));
            let pending = imre_exception_new(Kind::RuntimeError as u32, std::ptr::null());
            imre_error_set(pending);
            imre_record_release(record);
            assert_eq!(imre_error_take(), pending);
            imre_object_release(pending);
            imre_object_release(pending);
            assert!(weak_list.upgrade().is_none());
            assert!(weak_object.upgrade().is_none());
        }
        assert!(weak_text.upgrade().is_none());
        assert!(weak_integer.upgrade().is_none());
    }

    #[test]
    fn record_aliases_and_sole_owner_replacement_preserve_snapshots() {
        let kinds = [3, 258, 257];
        let descriptor = RecordDescriptor {
            length: 3,
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let text = StrOwner::new(Str::from("snapshot"));
        let weak = StrOwner::downgrade(&text);
        let word = StrOwner::as_ptr(&text) as Word;
        // SAFETY: metadata outlives the aliases; the replacement function models
        // exactly the compiler's owned field access protocol.
        unsafe {
            let record = imre_record_new(&descriptor);
            replace(record, 0, word, 3);
            replace(record, 1, Int::small(0).unwrap().into_raw(), 258);
            replace(record, 2, 1, 257);
            drop(text);
            imre_record_retain(record);
            replace(record, 0, word, 3);
            let saved = WordKind::new(3).acquire(WordKind::new(3).read_record_field(record));
            let replacement = StrOwner::new(Str::from("replacement"));
            let replacement_weak = StrOwner::downgrade(&replacement);
            replace(record, 0, StrOwner::as_ptr(&replacement) as Word, 3);
            drop(replacement);
            imre_record_release(record);
            assert_eq!(record.add(1).read(), 1);
            assert_eq!(record.add(2).read(), 1);
            imre_record_release(record);
            assert!(replacement_weak.upgrade().is_none());
            assert_eq!((&*(saved.word as *const Str)).as_str(), "snapshot");
            drop(saved);
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn wide_record_releases_every_initialized_field() {
        let kinds = [5; 65];
        let layout = RecordDescriptor {
            length: kinds.len(),
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let leaf = crate::objects::Words::new(2).into_object();
        let weak = crate::ObjectOwner::downgrade(&leaf);
        // SAFETY: the descriptor outlives the record and populated fields retain a live object.
        unsafe {
            let row = imre_record_try_new(&layout);
            assert!(!row.is_null());
            for field in (0..kinds.len()).step_by(2) {
                replace(row, field, crate::ObjectOwner::as_ptr(&leaf) as Word, 5);
            }
            drop(leaf);
            imre_record_release(row);
        }
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn escaped_array_record_keeps_only_its_own_fields_and_block_alive() {
        let kinds = [3, 3];
        let layout = RecordDescriptor {
            length: kinds.len(),
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let mut batch = RecordBatch::new(&layout).unwrap();
        let mut rows = crate::objects::words::Words::new(6);
        let mut blocks = Vec::new();
        let mut fields = Vec::new();
        // SAFETY: layout outlives the array and its escaped owner; each first
        // field takes the declared string kind and second fields stay zero.
        unsafe {
            for _ in 0..100 {
                let row = batch.allocate();
                let block = Shared::downgrade(batch.block.as_ref().unwrap());
                if blocks
                    .last()
                    .is_none_or(|previous: &crate::shared::Weak<Block>| {
                        block.as_ptr() != previous.as_ptr()
                    })
                {
                    blocks.push(block);
                }
                let field = StrOwner::new(Str::new("owned field"));
                fields.push(StrOwner::downgrade(&field));
                replace(row, 0, StrOwner::as_ptr(&field) as Word, 3);
                rows.values.push(row as Word);
            }
            assert!(blocks.len() > 1 && blocks.len() < fields.len());
            let escaped = rows.values[20] as *mut Word;
            imre_record_retain(escaped);
            drop(batch);
            drop(rows);
            assert_eq!(
                blocks
                    .iter()
                    .filter(|block| block.strong_count() > 0)
                    .count(),
                1
            );
            assert!(std::ptr::eq(descriptor(escaped), &layout));
            assert!(
                fields
                    .iter()
                    .enumerate()
                    .all(|(index, field)| (field.strong_count() > 0) == (index == 20))
            );

            let replacement = StrOwner::new(Str::new("replacement"));
            replace(escaped, 0, StrOwner::as_ptr(&replacement) as Word, 3);
            assert_eq!(fields[20].strong_count(), 0);
            imre_record_release(escaped);
            assert_eq!(StrOwner::strong_count(&replacement), 1);
            assert!(blocks.iter().all(|block| block.strong_count() == 0));
        }
    }

    #[test]
    fn cached_results_reuse_only_exclusive_records_and_release_their_fields() {
        let kinds = [3, 258];
        let descriptor = RecordDescriptor {
            length: kinds.len(),
            kinds: kinds.as_ptr(),
            semantics: std::ptr::null(),
        };
        let original = StrOwner::new(Str::from("cached field"));
        let original_weak = StrOwner::downgrade(&original);
        let replacement = StrOwner::new(Str::from("independent field"));
        let replacement_weak = StrOwner::downgrade(&replacement);
        // SAFETY: immutable metadata outlives every record. Each returned owner
        // is released once, and only a returned result mutates record fields.
        unsafe {
            let cache = imre_record_new(&descriptor);
            let exclusive = imre_record_try_cached_result(cache);
            assert_eq!(exclusive, cache);
            replace(exclusive, 0, StrOwner::as_ptr(&original) as Word, 3);
            replace(exclusive, 1, Int::small(7).unwrap().into_raw(), 258);
            drop(original);

            let shared = imre_record_try_cached_result(cache);
            assert_ne!(shared, cache);
            assert_eq!(shared.read(), 0);
            assert_eq!(shared.add(1).read(), 0);
            replace(shared, 0, StrOwner::as_ptr(&replacement) as Word, 3);
            replace(shared, 1, Int::small(9).unwrap().into_raw(), 258);
            drop(replacement);
            assert_eq!(
                (&*cache.cast::<*const Str>().read()).as_str(),
                "cached field"
            );
            assert_eq!(cache.add(1).read(), Int::small(7).unwrap().into_raw());

            imre_record_release(exclusive);
            let reused = imre_record_try_cached_result(cache);
            assert_eq!(reused, cache);
            imre_record_release(cache);
            assert!(original_weak.upgrade().is_some());
            imre_record_release(reused);
            assert!(original_weak.upgrade().is_none());
            assert!(replacement_weak.upgrade().is_some());
            imre_record_release(shared);
        }
        assert!(replacement_weak.upgrade().is_none());
    }
}
