//! Runtime for checked Imre IR on 64-bit hosts.
//!
//! Signed 63-bit integers have a canonical odd encoding. Larger positive i64
//! scalars can use the low 10 tag. Other integers have standalone or packed
//! owners. All three encodings are nonzero. Extension adapters normalize
//! incoming values before exposing them to generated code.
//! String and list handles are live reference-counted pointers of
//! their respective types. ABI arguments borrow these handles; results transfer
//! one owned reference unless an entry point explicitly documents a borrowed
//! result. Release functions consume one reference. Generated code
//! must never forge, confuse, or reuse released handles. Container operations
//! run without calling user code. Rebuilt C extensions can invoke callbacks
//! after the individual container operation has released all storage borrows.
//! Final resource release may close a file, but never installs a language error.
//! Handles belong to one execution thread. An operation must finish before
//! another operation accesses the same mutable storage; no storage reference may
//! escape. Buffer addresses stay private except for explicitly documented readonly
//! loop views whose compiler proof keeps the owner rooted and prevents all storage
//! mutation. Such views never enter language values or escape the loop. Aliased
//! handles are allowed and observe sequential mutations. Python.h APIs and
//! callbacks run on the same thread as the originating extension call.
//!
//! Recoverable calls enter with pending state clear. Language errors install an
//! owned thread-local exception; generated code checks the entry point's error
//! result immediately, before acquiring a returned word or reading out parameters.
//! Int-list reads/pop and text writes return raw zero on failure; Int-list replacements return
//! status zero on failure or one on success. Other integer failures return tagged
//! zero, pointer failures return null, and generic slot-word failures return an
//! uninterpreted zero. Successful calls do not clear a preexisting exception.
//! These private ABI contracts require a matching compiler and runtime archive.
//! Cleanup/error-state entry points remain valid while pending. Invalid ABI
//! inputs and allocator exhaustion remain fatal; neither uses Rust unwinding.
// WASI metadata (dev/ino/nlink/times) is only exposed by `std::os::wasi::fs`.
#![cfg_attr(target_os = "wasi", feature(wasi_ext))]
#![cfg_attr(all(target_os = "wasi", target_env = "p2"), feature(wasip2))]
#![cfg_attr(target_family = "wasm", feature(linkage))]

#[cfg(not(target_os = "wasi"))]
mod extensions;
mod fallible_box;
mod fiber;
mod floats;
mod format_grammar;
mod optional;
mod os_unix;
mod shared;
// Generated code polls `imre_signal_tripped` on every target. On WASI, which
// has no asynchronous signals, installing a handler fails with ENOSYS.
mod signals;
use imre_ast::source_arguments;
mod string_cache;
mod string_cursor;
mod string_owner;
mod sumprod;
mod tee;
#[cfg(all(target_os = "wasi", target_env = "p3"))]
mod wasip3_entropy;
mod zstd_streams;
use shared::Shared;
type ObjectOwner = Shared<objects::Object>;
type ListOwner = Shared<List>;
type WeakObject = shared::Weak<objects::Object>;
use string_owner::{StrOwner, WeakStr};
mod indexed_add;
mod integer_power;
mod integer_reduction;
mod integer_text;
mod nominal_classes;
mod objects;
mod python_hash;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod run_start;
mod word64;

mod prefix_words;

use objects::exceptions::{Error, Kind, Result, finish};

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive, Zero};
use std::borrow::Cow;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::io::{self, IsTerminal, Write};
use std::mem::{ManuallyDrop, MaybeUninit};
use std::os::fd::AsFd;
use std::sync::{LazyLock, Mutex, Once, OnceLock};

const MIN_SMALL: i64 = -(1_i64 << 62);
const MAX_SMALL: i64 = (1_i64 << 62) - 1;
/// One tagged runtime word: an inline small integer or a tagged pointer.
///
/// Generated code passes every handle, length and index as LLVM `i64`, so the
/// word stays 64 bits on every target. 64-bit hosts use `usize`, which keeps
/// their code unchanged; 32-bit targets such as `wasm32-wasip1` use `u64` and
/// zero-extend pointers into it. Allocation alignment of at least 8 keeps the
/// low tag bits free either way.
#[cfg(target_pointer_width = "64")]
pub(crate) type Word = usize;
#[cfg(target_pointer_width = "32")]
pub(crate) type Word = u64;

const _: () = assert!(size_of::<Word>() == 8 && align_of::<BigInt>() >= 2);

/// The length, index or byte offset a word carries (generated code passes
/// these as `i64`). The identity on 64-bit targets. On 32-bit targets a word
/// beyond the address space saturates to `usize::MAX`, which is what a negative
/// sentinel or oversized index already is on 64-bit: bounds checks then reject
/// it exactly as they do natively, where truncation could make it valid.
#[inline]
#[allow(clippy::useless_conversion)] // Word is usize on 64-bit targets.
pub(crate) fn usize_of(word: Word) -> usize {
    usize::try_from(word).unwrap_or(usize::MAX)
}

/// Lists use nonzero elements at least eight bytes wide, and a Vec allocation
/// cannot exceed `isize::MAX` bytes. The compiler shares this inclusive bound
/// when proving that a list length and derived indices fit tagged small integers.
pub const MAX_LIST_LEN: usize = (isize::MAX as usize) / 8;

/// Owns exactly one integer reference; small integers require no allocation.
#[repr(transparent)]
struct Int(Word);

/// Standalone immutable digits leave bit three free for a packed prefix slot.
#[repr(C, align(16))]
struct HeapInt(BigInt);

fn wide_owner(value: BigInt) -> Shared<HeapInt> {
    Shared::new(HeapInt(value))
}

const _: () =
    assert!(size_of::<Int>() == 8 && align_of::<Int>() == 8 && MAX_LIST_LEN <= MAX_SMALL as usize);

impl Int {
    fn from_usize(value: usize) -> Self {
        if value <= MAX_SMALL as usize {
            Self(((value as Word) << 1) | 1)
        } else {
            Self::new(BigInt::from(value))
        }
    }

    /// File sizes and offsets are 64-bit on every target, WASI's included.
    fn from_u64(value: u64) -> Self {
        if value <= MAX_SMALL as u64 {
            Self(((value as Word) << 1) | 1)
        } else {
            Self::new(BigInt::from(value))
        }
    }

    fn new(value: BigInt) -> Self {
        if let Some(value) = value.to_i64()
            && let Some(small) = Self::small(value)
        {
            return small;
        }
        Self(Shared::into_raw(wide_owner(value)) as Word)
    }

    fn try_new(value: BigInt) -> std::result::Result<Self, std::alloc::AllocError> {
        if let Some(small) = value.to_i64().and_then(Self::small) {
            return Ok(small);
        }
        Shared::try_new(HeapInt(value)).map(|owner| Self(Shared::into_raw(owner) as Word))
    }

    fn try_from_i64(value: i64) -> std::result::Result<Self, std::alloc::AllocError> {
        if let Some(small) = Self::small(value) {
            return Ok(small);
        }
        Self::try_new(BigInt::from(value))
    }

    fn small(value: i64) -> Option<Self> {
        (MIN_SMALL..=MAX_SMALL)
            .contains(&value)
            .then(|| Self(((value as Word) << 1) | 1))
    }

    // Odd words use the signed 63-bit ABI, including negative values.
    // Both owner forms have two zero low bits. The spare 10 tag therefore
    // carries exactly the remaining nonnegative i64 values, with bit 62
    // implicit. Keep as_small() strict: callers use it to prove that
    // shifting the *raw word* right by one gives the signed value.
    #[inline]
    fn immediate(value: i64) -> Option<Self> {
        if value > MAX_SMALL {
            Some(Self(((value as Word) << 2) | 2))
        } else {
            Self::small(value)
        }
    }

    #[inline]
    fn as_extended(&self) -> Option<i64> {
        (self.0 & 3 == 2).then_some(((self.0 >> 2) as i64) | (1_i64 << 62))
    }

    #[inline]
    fn as_inline(&self) -> Option<i64> {
        self.as_small().or_else(|| self.as_extended())
    }

    fn as_small(&self) -> Option<i64> {
        (self.0 & 1 == 1).then_some((self.0 as i64) >> 1)
    }

    /// Borrows the allocation while the owning handle remains live.
    #[inline]
    fn big(&self) -> Cow<'_, BigInt> {
        if let Some(value) = self.as_inline() {
            Cow::Owned(BigInt::from(value))
        } else if self.0 & prefix_words::TAG != 0 {
            Cow::Owned(prefix_words::number(self))
        } else {
            // SAFETY: this aligned word owns standalone immutable digits.
            Cow::Borrowed(unsafe { &(*(self.0 as *const HeapInt)).0 })
        }
    }

    fn is_prefix(&self) -> bool {
        self.0 & (prefix_words::TAG | 3) == prefix_words::TAG
    }

    #[inline]
    fn as_i128(&self) -> Option<i128> {
        if let Some(n) = self.as_inline() {
            Some(i128::from(n))
        } else if self.is_prefix() {
            prefix_words::short(self)
        } else {
            self.big().to_i128()
        }
    }

    fn bits(&self) -> u64 {
        if let Some(n) = self.as_inline() {
            u64::from(u64::BITS - n.unsigned_abs().leading_zeros())
        } else if self.is_prefix() {
            prefix_words::bits(self)
        } else {
            self.big().bits()
        }
    }

    /// Count the set bits in the absolute value, including for negative integers.
    fn bit_count(&self) -> Self {
        let count = if let Some(value) = self.as_inline() {
            u64::from(value.unsigned_abs().count_ones())
        } else {
            self.big().magnitude().count_ones()
        };
        Self::from_usize(count as usize)
    }

    /// Counts magnitude bits, excluding the sign and leading zeroes.
    fn bit_length(&self) -> Self {
        Self::from_usize(self.bits() as usize)
    }

    /// Add tagged operands directly, including when only one input is wide.
    fn add(&self, other: &Self) -> Self {
        match (self.as_small(), other.as_small()) {
            // The full sum of two signed 63-bit values fits i64.
            (Some(a), Some(b)) => Self::from(a + b),
            // The numerical backing is immutable. Boxed operations give each
            // result its own Python object independently of these shared digits.
            (Some(0), None) => other.clone(),
            (None, Some(0)) => self.clone(),
            (Some(a), None) => Self::new(other.big().as_ref() + a),
            (None, Some(b)) => Self::new(self.big().as_ref() + b),
            (None, None) => Self::new(self.big().as_ref() + other.big().as_ref()),
        }
    }

    /// Every C int fits in the immediate representation of a canonical integer.
    fn to_c_int(&self) -> Result<libc::c_int> {
        self.as_small()
            .and_then(|n| libc::c_int::try_from(n).ok())
            .ok_or_else(|| {
                Error::new(
                    Kind::OverflowError,
                    "Python int too large to convert to C int",
                )
            })
    }

    fn to_i64(&self) -> Option<i64> {
        self.as_inline().or_else(|| self.big().to_i64())
    }

    /// Convert a SystemExit integer code to the native process status.
    fn exit_status(&self) -> i32 {
        self.to_i64().unwrap_or(-1) as i32
    }

    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        if let (Some(x), Some(y)) = (self.as_small(), other.as_small()) {
            x.cmp(&y)
        } else if let (Some(x), Some(y)) = (self.as_i128(), other.as_i128()) {
            x.cmp(&y)
        } else {
            self.big().cmp(&other.big())
        }
    }

    fn into_raw(self) -> Word {
        ManuallyDrop::new(self).0
    }

    /// Borrows an ABI argument without acquiring or consuming its reference.
    unsafe fn borrow(raw: Word) -> ManuallyDrop<Self> {
        ManuallyDrop::new(Self(raw))
    }
}

impl From<i64> for Int {
    fn from(value: i64) -> Self {
        Self::small(value).unwrap_or_else(|| Self::new(BigInt::from(value)))
    }
}

impl std::fmt::Display for Int {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(small) = self.as_inline() {
            small.fmt(f)
        } else {
            self.big().fmt(f)
        }
    }
}

impl Clone for Int {
    fn clone(&self) -> Self {
        if self.0 & 3 == 0 {
            // SAFETY: the original Int owns a live strong reference.
            unsafe {
                if self.0 & prefix_words::TAG != 0 {
                    prefix_words::retain(self.0);
                } else {
                    Shared::increment_strong_count(self.0 as *const HeapInt);
                }
            }
        }
        Self(self.0)
    }
}

impl Drop for Int {
    fn drop(&mut self) {
        if self.0 & 3 == 0 {
            // SAFETY: this Int owns exactly the reference being released.
            unsafe {
                if self.0 & prefix_words::TAG != 0 {
                    prefix_words::release(self.0);
                } else {
                    Shared::decrement_strong_count(self.0 as *const HeapInt);
                }
            }
        }
    }
}

/// Interior storage whose aliases are mediated by the closed runtime ABI.
///
/// The higher-ranked closures cannot return references tied to their input.
/// Access remains unsafe: a closure could otherwise reenter through an aliased
/// handle while its storage reference is live. Owned elements may escape after
/// acquisition; storage references and buffer pointers may not escape these
/// closures. Readonly loop views use a separate whole-loop proof.
#[repr(transparent)]
struct StorageCell<T>(UnsafeCell<T>);

impl<T> StorageCell<T> {
    fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    fn into_inner(self) -> T {
        self.0.into_inner()
    }

    /// # Safety
    /// No mutable reference to this storage may be live. The closure must not
    /// reenter an operation on this cell, and no storage reference or buffer
    /// address may escape. All access must remain on the owning thread.
    #[inline(always)]
    unsafe fn with<R>(&self, read: impl for<'a> FnOnce(&'a T) -> R) -> R {
        // SAFETY: the caller guarantees nonoverlapping, nonreentrant access.
        read(unsafe { &*self.0.get() })
    }

    /// Read two operands, borrowing their storage once if they are aliases.
    ///
    /// # Safety
    /// The same requirements as `with` apply to both cells. In particular,
    /// `read` must not reenter either cell or let a storage pointer escape.
    unsafe fn with_pair<R>(&self, other: &Self, read: impl FnOnce(&T, &T) -> R) -> R {
        // SAFETY: only distinct cells are entered together. For aliases the two
        // operands share the immutable reference from a single call to with.
        unsafe {
            self.with(|left| {
                if std::ptr::eq(self, other) {
                    read(left, left)
                } else {
                    other.with(|right| read(left, right))
                }
            })
        }
    }

    /// # Safety
    /// No other reference to this storage may be live. The closure must not
    /// reenter an operation on this cell, and no storage reference or buffer
    /// address may escape. All access must remain on the owning thread. Return
    /// displaced owners so they are dropped only after mutable access ends.
    #[inline(always)]
    unsafe fn with_mut<R>(&self, write: impl for<'a> FnOnce(&'a mut T) -> R) -> R {
        // SAFETY: the caller guarantees exclusive, nonreentrant access.
        write(unsafe { &mut *self.0.get() })
    }
}

/// An opaque, nonmoving list allocation. Only a proven readonly loop borrows its buffer.
pub struct List(IntListStorage);

// Lower bits count slots charged to the bounded speculative capacity budget.
// The high bit proves that every element is a tagged signed 32-bit integer.
const ALL_I32_LIST_VALUES: usize = 1 << (usize::BITS - 1);

// A detached list stays observably empty until a callback adds an
// element, even when a later pop or clear restores the empty contents.
const SORTING_EMPTY: usize = ALL_I32_LIST_VALUES >> 1;
// Every slot has the immediate tag, but it can span the entire tagged
// range. A checked walk preserves this weaker proof across in-place edits.
const ALL_IMMEDIATE: usize = SORTING_EMPTY >> 1;
const WIDTH_PROOFS: usize = ALL_I32_LIST_VALUES | ALL_IMMEDIATE;
const HINT_SLOTS: usize = ALL_IMMEDIATE - 1;
// The list and its two reference counts fit in 64 bytes on 64-bit hosts.
// Four-element rows need no separate allocation for their contents.
const INLINE_INTS: usize = 4;
type IntWords = smallvec::SmallVec<[Int; INLINE_INTS]>;

struct IntListStorage {
    words: StorageCell<IntWords>,
    flags: Cell<usize>,
}

impl IntListStorage {
    #[inline(always)]
    unsafe fn with<R>(&self, read: impl FnOnce(&IntWords) -> R) -> R {
        // SAFETY: the caller supplies the nonreentrant storage borrow.
        unsafe { self.words.with(read) }
    }

    unsafe fn with_pair<R>(&self, other: &Self, read: impl FnOnce(&IntWords, &IntWords) -> R) -> R {
        // SAFETY: the caller roots both lists through the read.
        unsafe { self.words.with_pair(&other.words, read) }
    }

    /// Replacing an element by an immediate in an all-immediate list
    /// preserves the tag proof, but can still exceed signed 32 bits.
    /// No assumption about other elements follows from a single store.
    #[inline(always)]
    unsafe fn replace_slot<R>(&self, tagged: bool, write: impl FnOnce(&mut [Int]) -> R) -> R {
        let flags = self.flags.get();
        if flags & WIDTH_PROOFS != 0 {
            let proof = if tagged { ALL_IMMEDIATE } else { 0 };
            self.flags.set((flags & !WIDTH_PROOFS) | proof);
        }
        // SAFETY: exclusive access to existing slots. The only write
        // permitted by the caller stores one word of the specified tag.
        unsafe { self.words.with_mut(|values| write(values.as_mut_slice())) }
    }

    /// Overwriting existing slots invalidates the width proof but cannot
    /// change the sort flag: a detached empty list has no slots to overwrite.
    #[inline(always)]
    unsafe fn with_slots_mut<R>(&self, write: impl FnOnce(&mut [Int]) -> R) -> R {
        let flags = self.flags.get();
        if flags & WIDTH_PROOFS != 0 {
            self.flags.set(flags & !WIDTH_PROOFS);
        }
        // SAFETY: the caller supplies the exclusive nonreentrant borrow.
        unsafe { self.words.with_mut(|values| write(values.as_mut_slice())) }
    }

    #[inline(always)]
    /// Every mutation, including one through an alias, ends the width proof.
    unsafe fn with_mut<R>(&self, write: impl FnOnce(&mut IntWords) -> R) -> R {
        let flags = self.flags.get();
        if flags & !HINT_SLOTS == 0 {
            // SAFETY: the caller supplies the exclusive nonreentrant borrow.
            return unsafe { self.words.with_mut(write) };
        }
        self.flags.set(flags & !WIDTH_PROOFS);
        // SAFETY: the caller supplies the exclusive nonreentrant borrow.
        unsafe {
            self.words.with_mut(|values| {
                let result = write(values);
                if flags & SORTING_EMPTY != 0 && !values.is_empty() {
                    self.flags.set(self.flags.get() & !SORTING_EMPTY);
                }
                result
            })
        }
    }
}

impl List {
    fn new(values: Vec<Int>) -> Self {
        Self(IntListStorage {
            words: StorageCell::new(IntWords::from_vec(values)),
            flags: Cell::new(0),
        })
    }

    fn release_range_hint(&self) {
        let flags = self.0.flags.get();
        let slots = flags & HINT_SLOTS;
        if slots != 0 {
            self.0.flags.set(flags & !HINT_SLOTS);
            let _ = RANGE_HINT_SLOTS.try_with(|used| used.set(used.get() - slots));
        }
    }
}

const MAX_REUSED_LIST_CAPACITY: usize = 32_768;
const MAX_LIVE_RANGE_HINT_SLOTS: usize = 2 * MAX_REUSED_LIST_CAPACITY;

thread_local! {
    // A loop can break or raise before filling its output. Bound speculative
    // capacity across all live lists, including buffers obtained from the cache.
    static RANGE_HINT_SLOTS: Cell<usize> = const { Cell::new(0) };
    // Only empty buffers enter these newest-first slots: no integer owners or
    // list identities survive here. Retention is bounded to 512 KiB per thread.
    static LIST_BUFFERS: RefCell<[Vec<Int>; 2]> = const {
        RefCell::new([Vec::new(), Vec::new()])
    };
    // Headers contain neither element owners nor spilled buffers. Only unique
    // allocations without Weak references enter these bounded slots.
    static LIST_HEADERS: RefCell<[Option<ListOwner>; 2]> = const {
        RefCell::new([None, None])
    };
}

/// Reuses an unobservable list header and installs the supplied buffer.
fn cached_list(values: &mut Vec<Int>) -> Option<ListOwner> {
    let mut owner = LIST_HEADERS
        .try_with(|headers| {
            let Ok(mut headers) = headers.try_borrow_mut() else {
                return None;
            };
            let next = headers[1].take();
            std::mem::replace(&mut headers[0], next)
        })
        .ok()
        .flatten()?;
    let list = ListOwner::get_mut(&mut owner).expect("cached list header is unique");
    let storage = list.0.words.0.get_mut();
    debug_assert!(storage.is_empty() && !storage.spilled());
    *storage = IntWords::from_vec(std::mem::take(values));
    Some(owner)
}

fn try_new_list(mut values: Vec<Int>) -> std::result::Result<ListOwner, std::alloc::AllocError> {
    cached_list(&mut values).map_or_else(|| ListOwner::try_new(List::new(values)), Ok)
}

fn new_list_owner(mut values: Vec<Int>) -> ListOwner {
    cached_list(&mut values).unwrap_or_else(|| ListOwner::new(List::new(values)))
}

fn new_list(values: Vec<Int>) -> *const List {
    ListOwner::into_raw(new_list_owner(values))
}

/// Consumes a list owner, caching at most two headers whose identities can no
/// longer be observed. Elements are destroyed before caching, using the same
/// BigInt cleanup and bounded buffer reuse as ordinary List destruction.
/// `ListOwner::get_mut` excludes Weak observers as well as other strong owners.
fn recycle_list_header(mut owner: ListOwner) {
    if ListOwner::strong_count(&owner) != 1 {
        return;
    }
    let _ = LIST_HEADERS.try_with(|headers| {
        let Ok(mut headers) = headers.try_borrow_mut() else {
            return;
        };
        // Bulk destruction needn't clear a header only to evict another one.
        if headers[1].is_some() {
            return;
        }
        let Some(list) = ListOwner::get_mut(&mut owner) else {
            return;
        };
        *list = List::new(Vec::new());
        headers[1] = headers[0].replace(owner);
    });
}

/// Reuses the smallest suitable empty buffer for a known result size. Limiting
/// excess capacity avoids attaching large allocations to small, long-lived lists.
/// Cache misses leave allocation and its existing error handling to the caller.
fn take_list_buffer(requested: usize) -> Vec<Int> {
    if requested == 0 || requested > MAX_REUSED_LIST_CAPACITY {
        return Vec::new();
    }
    take_cached_list_buffer(|buffers| {
        buffers
            .iter()
            .enumerate()
            .filter(|(_, buffer)| (requested..=requested * 2).contains(&buffer.capacity()))
            .min_by_key(|(_, buffer)| buffer.capacity())
            .map(|(index, _)| index)
    })
}

/// Removes a selected empty buffer and leaves the other in the newest slot.
fn take_cached_list_buffer(select: impl FnOnce(&[Vec<Int>; 2]) -> Option<usize>) -> Vec<Int> {
    LIST_BUFFERS
        .try_with(|buffers| {
            let Ok(mut buffers) = buffers.try_borrow_mut() else {
                return Vec::new();
            };
            let Some(index) = select(&buffers) else {
                return Vec::new();
            };
            let buffer = std::mem::take(&mut buffers[index]);
            if index == 0 {
                buffers.swap(0, 1);
            }
            buffer
        })
        .unwrap_or_default()
}

/// Retains only empty, bounded buffers. Evicted storage is freed after the TLS
/// borrow ends; reentry or TLS destruction simply frees the incoming buffer.
fn recycle_list_buffer(values: &mut Vec<Int>) {
    if !values.is_empty() || !(1..=MAX_REUSED_LIST_CAPACITY).contains(&values.capacity()) {
        return;
    }
    let buffer = std::mem::take(values);
    let evicted = LIST_BUFFERS.try_with(|buffers| {
        let Ok(mut buffers) = buffers.try_borrow_mut() else {
            return buffer;
        };
        let previous = std::mem::replace(&mut buffers[0], buffer);
        std::mem::replace(&mut buffers[1], previous)
    });
    drop(evicted);
}

impl Drop for List {
    /// A producer proof or a tag reduction skips cleanup when every integer is
    /// immediate. Any BigInt leaves the ordinary drop path responsible for
    /// releasing all owners, including repeated references to the same integer.
    fn drop(&mut self) {
        self.release_range_hint();
        let values = self.0.words.0.get_mut();
        if self.0.flags.get() & WIDTH_PROOFS != 0
            || values.iter().fold(1, |tags: Word, value| tags & value.0) & 1 != 0
        {
            // SAFETY: a low one bit proves each Int owns no allocation, so its
            // destructor has no effect. Exclusive List destruction owns the buffer;
            // clearing its length permits bounded buffer reuse without owners.
            unsafe { values.set_len(0) };
            if values.spilled() {
                recycle_list_buffer(&mut std::mem::take(values).into_vec());
            }
        }
    }
}

/// Immutable UTF-8 storage behind an opaque shared handle. Short strings fit inside
/// that allocation; longer strings own a separate buffer. LLVM never reads this
/// representation directly.
pub type Str = compact_str::CompactString;

// CompactString 0.10 assumes the capacity fits below its tag before allocation.
const MAX_STR_CAPACITY: usize = (usize::MAX >> 8) - 1;

/// Reserve a calculated output size, which may exceed any individual input.
fn try_str_buffer(bytes: usize) -> Option<Str> {
    if bytes > MAX_STR_CAPACITY {
        return None;
    }
    Str::try_with_capacity(bytes).ok()
}

/// Immutable byte storage; native handles share ownership and expose no mutable view.
pub use bytes_owner::Bytes;
/// CPython's variable-size bytes header, cached hash and trailing NUL also need to fit.
pub(crate) const MAX_BYTES_LEN: usize = isize::MAX as usize - (4 * size_of::<usize>() + 1);

/// Reserve initialized I/O storage without touching each page before a read.
pub(crate) fn zeroed_io_buffer(size: usize) -> Result<Vec<u8>> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let layout = std::alloc::Layout::array::<u8>(size).map_err(|_| Error::allocation())?;
    // SAFETY: size is nonzero and layout describes exactly size bytes.
    let data = unsafe { std::alloc::alloc_zeroed(layout) };
    if data.is_null() {
        return Err(Error::allocation());
    }
    // SAFETY: this initialized allocation has the layout Vec<u8> uses for size bytes.
    Ok(unsafe { Vec::from_raw_parts(data, size, size) })
}

/// Release unused byte capacity when possible, preserving data if allocation fails.
///
/// Compaction follows a successful read, so its optional allocation must not abort
/// or turn already-consumed input into an error.
pub(crate) fn compact_bytes(bytes: &mut Vec<u8>) {
    let len = bytes.len();
    let capacity = bytes.capacity();
    if len == capacity {
        return;
    }
    if len == 0 {
        *bytes = Vec::new();
        return;
    }
    let layout = std::alloc::Layout::array::<u8>(capacity).expect("valid byte vector layout");
    let data = bytes.as_mut_ptr();
    std::mem::forget(std::mem::take(bytes));
    // SAFETY: the nonempty vector used the global allocator with this layout.
    // A refusal retains data; success transfers ownership to the resized pointer.
    let resized = unsafe { std::alloc::realloc(data, layout, len) };
    let (data, capacity) = if resized.is_null() {
        (data, capacity)
    } else {
        (resized, len)
    };
    // SAFETY: both branches recover the allocation's unique owner, initialized
    // length and exact allocation layout without any intervening allocation.
    *bytes = unsafe { Vec::from_raw_parts(data, len, capacity) };
}
mod bytes_owner;
pub(crate) use bytes_owner::BytesOwner;

/// The caller roots a byte handle for the duration of this ownership increment.
unsafe fn acquire_bytes(word: Word) -> BytesOwner {
    if word == 0 {
        fail("TypeError", "unexpected null runtime handle");
    }
    // SAFETY: the caller supplies the data pointer of a live BytesOwner.
    unsafe { BytesOwner::acquire(word as *const Bytes) }
}

unsafe fn retain_bytes(value: *const Bytes) {
    // SAFETY: the caller roots this exact bytes handle.
    let _ = BytesOwner::into_raw(unsafe { acquire_bytes(value as Word) });
}

unsafe fn release_bytes(value: *const Bytes) {
    // SAFETY: the caller transfers one strong reference.
    drop(unsafe { BytesOwner::from_raw(value) });
}

/// Generated main installs Python's I/O signal dispositions before user code.
/// Native callers that enter through a writer use the same initialization.
fn initialize_io() {
    static INITIALIZED: Once = Once::new();
    INITIALIZED.call_once(|| {
        // WASI delivers no signals: a broken pipe is only EPIPE.
        #[cfg(unix)]
        for signal in [libc::SIGPIPE, libc::SIGXFSZ] {
            // SAFETY: SIG_IGN is a valid disposition for both fixed signals.
            if unsafe { libc::signal(signal, libc::SIG_IGN) } == libc::SIG_ERR {
                // Avoid fail(), which would recursively initialize OUTPUT here.
                let error = io::Error::last_os_error();
                let _ = writeln!(
                    io::stderr().lock(),
                    "OSError: could not initialize I/O signals: {error}"
                );
                std::process::exit(1);
            }
        }
    });
}

/// Standard output uses bounded block buffering for pipes and files, while
/// terminals flush each printed line. LLVM supplies the process entry point, so
/// input, fatal errors, and normal entry-point return explicitly flush it.
struct Output<W = RawOutput> {
    raw: BinaryOutput<W>,
    text: text_output::PendingText,
    line_buffered: bool,
    captures: Vec<Vec<u8>>,
    signature_emitted: bool,
}

struct BinaryOutput<W> {
    inner: W,
    buffer: Vec<u8>,
    written: usize,
}

/// A buffered write can accept bytes into the kernel and its own buffer before it stalls.
#[derive(Debug)]
struct BlockedWrite {
    errno: i32,
    accepted: usize,
}

impl BlockedWrite {
    const DESCRIPTION: &'static str = "write could not complete without blocking";

    fn error(error: io::Error, accepted: usize) -> io::Error {
        if error.kind() != io::ErrorKind::WouldBlock {
            return error;
        }
        io::Error::new(
            io::ErrorKind::WouldBlock,
            Self {
                errno: error.raw_os_error().unwrap_or(libc::EAGAIN),
                accepted,
            },
        )
    }
}

impl std::fmt::Display for BlockedWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(Self::DESCRIPTION)
    }
}

impl std::error::Error for BlockedWrite {}

/// Write directly so both standard buffers report errors on the underlying descriptor.
enum RawOutput {
    Stdout,
    Stderr,
}

impl Write for RawOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stdout => rustix::io::write(io::stdout(), bytes),
            Self::Stderr => rustix::io::write(io::stderr(), bytes),
        }
        .map_err(Into::into)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct StdioSettings {
    stdout_capacity: usize,
    stderr_capacity: usize,
    stdout_line_buffered: bool,
}

static STDIO_SETTINGS: OnceLock<StdioSettings> = OnceLock::new();

fn stdio_settings() -> &'static StdioSettings {
    STDIO_SETTINGS.get_or_init(|| {
        fn capacity(stream: impl AsFd) -> usize {
            let block_size = rustix::fs::fstat(stream).map_or(0, |stat| stat.st_blksize.into());
            text_output::binary_capacity(block_size)
        }
        let stdout = io::stdout();
        StdioSettings {
            stdout_capacity: capacity(&stdout),
            stderr_capacity: capacity(io::stderr()),
            stdout_line_buffered: stdout.is_terminal(),
        }
    })
}

/// Capture a fixed entry's streams from its startup descriptors. A negative
/// `utf8_mode` uses the runtime's environment and locale settings.
#[unsafe(no_mangle)]
pub extern "C" fn imre_stdio_start(ignore_environment: u32, utf8_mode: i32, unbuffered: u32) {
    signals::initialize_interrupt();
    prepare_stdio(
        ignore_environment != 0,
        (utf8_mode >= 0).then_some(utf8_mode != 0),
        unbuffered != 0,
    );
    stdio_settings();
}

fn prepare_stdio(ignore_environment: bool, utf8: Option<bool>, unbuffered: bool) {
    if unbuffered {
        STDIO_SETTINGS.get_or_init(|| StdioSettings {
            stdout_capacity: 0,
            stderr_capacity: 0,
            stdout_line_buffered: false,
        });
    }
    sys::initialize_encoding(ignore_environment, utf8);
}

impl<W: Write> Output<W> {
    /// Line buffering inspects the input characters before the codec maps them to bytes.
    fn write_encoded(&mut self, encoded: &[u8], original: &[u8]) -> io::Result<()> {
        self.write_chunk(
            encoded,
            self.line_buffered && memchr::memchr2(b'\r', b'\n', original).is_some(),
        )
    }

    fn write_chunk(&mut self, bytes: &[u8], flush_line: bool) -> io::Result<()> {
        if self.raw.buffer.capacity() == 0 {
            return self.raw.write_all(bytes);
        }
        self.text.write(&mut self.raw, bytes, flush_line)
    }

    fn with_stream(stream: W, capacity: usize, line_buffered: bool) -> Self {
        // With zero capacity every write goes directly to the stream.
        let mut buffer = Vec::new();
        let _ = buffer.try_reserve_exact(capacity);
        Self {
            raw: BinaryOutput {
                inner: stream,
                buffer,
                written: 0,
            },
            text: text_output::PendingText::default(),
            line_buffered,
            captures: Vec::new(),
            signature_emitted: false,
        }
    }
}

impl<W: Write> Write for Output<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(captured) = self.captures.last_mut() {
            captured
                .try_reserve(bytes.len())
                .map_err(|_| io::ErrorKind::OutOfMemory)?;
            captured.extend_from_slice(bytes);
            return Ok(());
        }
        self.write_encoded(bytes, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.captures.is_empty() {
            return Ok(());
        }
        self.text.flush(&mut self.raw)
    }
}

impl<W: Write> BinaryOutput<W> {
    /// Buffer writes to a file or pipe up to its configured binary capacity.
    fn with_buffer(buffer: Vec<u8>, inner: W) -> Self {
        Self {
            inner,
            buffer,
            written: 0,
        }
    }

    fn try_buffer(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty()
            || (bytes.len() < self.buffer.capacity()
                && bytes.len() <= self.buffer.capacity() - self.buffer.len())
        {
            self.buffer.extend_from_slice(bytes);
            return true;
        }
        false
    }

    /// Make at most one raw write, committing its count before the caller checks signals.
    /// A nonblocking write can instead accept the remaining input into the buffer.
    fn write_step(
        &mut self,
        bytes: &[u8],
        sent: &mut usize,
        write: impl FnOnce(&mut W, &[u8]) -> io::Result<usize>,
    ) -> io::Result<bool> {
        let remaining = &bytes[*sent..];
        let result = if self.buffer.is_empty() {
            write(&mut self.inner, remaining).and_then(nonzero_write)
        } else {
            self.flush_step(write).map(|()| 0)
        };
        match result {
            Ok(count) => {
                *sent += count;
                Ok(true)
            }
            Err(error) => {
                self.buffer_after_error(remaining, *sent, error)?;
                *sent = bytes.len();
                Ok(false)
            }
        }
    }

    #[cold]
    fn write_all_slow(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut sent = 0;
        loop {
            if let Err(error) = self.write_step(bytes, &mut sent, Write::write)
                && error.kind() != io::ErrorKind::Interrupted
            {
                return Err(error);
            }
            if self.try_buffer(&bytes[sent..]) {
                return Ok(());
            }
        }
    }

    /// After a nonblocking write stalls, keep as much of the new input as fits
    /// behind the unwritten portion of the previous buffer.
    fn buffer_after_error(
        &mut self,
        bytes: &[u8],
        sent: usize,
        error: io::Error,
    ) -> io::Result<()> {
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(error);
        }
        self.buffer.drain(..self.written);
        self.written = 0;
        let count = bytes.len().min(self.buffer.capacity() - self.buffer.len());
        self.buffer.extend_from_slice(&bytes[..count]);
        if count < bytes.len() {
            return Err(BlockedWrite::error(error, sent + count));
        }
        Ok(())
    }

    /// Flush a single prefix. A handler may raise before the next flush.
    fn flush_step(
        &mut self,
        write: impl FnOnce(&mut W, &[u8]) -> io::Result<usize>,
    ) -> io::Result<()> {
        let count = nonzero_write(write(&mut self.inner, &self.buffer[self.written..])?)?;
        self.written += count;
        if self.written == self.buffer.len() {
            self.buffer.clear();
            self.written = 0;
        }
        Ok(())
    }

    fn flush_buffer(&mut self) -> io::Result<()> {
        while !self.buffer.is_empty() {
            if let Err(error) = self.flush_step(Write::write)
                && error.kind() != io::ErrorKind::Interrupted
            {
                return Err(error);
            }
        }
        Ok(())
    }
}

fn nonzero_write(count: usize) -> io::Result<usize> {
    if count == 0 {
        Err(io::ErrorKind::WriteZero.into())
    } else {
        Ok(count)
    }
}

impl<W: Write> Write for BinaryOutput<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.try_buffer(bytes) {
            return Ok(());
        }
        self.write_all_slow(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_buffer()
            .and_then(|()| self.inner.flush())
            .map_err(|error| BlockedWrite::error(error, 0))
    }
}

static OUTPUT: LazyLock<Mutex<Output>> = LazyLock::new(|| {
    initialize_io();
    Mutex::new(Output::with_stream(
        RawOutput::Stdout,
        stdio_settings().stdout_capacity,
        stdio_settings().stdout_line_buffered,
    ))
});

mod doctest;
mod sys;
mod text_output;

/// Raise encoding and descriptor errors after releasing the stdout lock.
fn output_text(value: &str) {
    if let Err(error) = objects::stdio::write_line(value, || sys::error_text(value)) {
        error.raise();
    }
}

/// The caller handles errors only after this function releases the writer lock.
fn flush_stdout() -> io::Result<()> {
    let Some(output) = LazyLock::get(&OUTPUT) else {
        return Ok(());
    };
    output
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .flush()
}

/// Reports an unrecoverable allocation failure or violated internal ABI contract.
#[cold]
#[inline(never)]
fn fail(kind: &str, message: &str) -> ! {
    // Preserve pending output and the original exception category. A failed
    // best-effort flush must neither recurse through fail nor hold this lock.
    let _ = flush_stdout();
    let _ = sys::flush_stderr();
    let _ = writeln!(io::stderr().lock(), "{kind}: {message}");
    std::process::exit(1)
}

/// Flush both standard streams and return the process's final exit status.
#[unsafe(no_mangle)]
pub extern "C" fn imre_finish_stdio() -> i32 {
    let stderr = sys::flush_stderr();
    objects::exceptions::finish_native_stdio(0, flush_stdout(), stderr)
}

/// Reads a compiler-provided UTF-8 byte span without taking ownership.
unsafe fn text<'a>(data: *const u8, length: usize) -> &'a str {
    // SAFETY: the ABI caller provides a readable span for the duration of the call.
    let bytes = unsafe { std::slice::from_raw_parts(data, length) };
    std::str::from_utf8(bytes).unwrap_or_else(|_| fail("ValueError", "invalid UTF-8"))
}

/// # Safety
/// `value` must be a live integer handle as described in the module contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_retain(value: Word) {
    // SAFETY: the ABI contract provides the borrowed integer.
    let value = unsafe { Int::borrow(value) };
    let _ = (*value).clone().into_raw();
}

/// # Safety
/// Consumes one owned integer reference under the module contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_release(value: Word) {
    drop(Int(value));
}

/// # Safety
/// The byte span must be readable and contain a Ruff-validated integer literal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_literal(data: *const u8, length: Word) -> Word {
    let length = usize_of(length);
    // SAFETY: the caller owns the compiler-generated literal span.
    let literal = unsafe { text(data, length) };
    Int::new(
        parse_integer_literal(literal)
            .unwrap_or_else(|| fail("ValueError", "invalid integer literal")),
    )
    .into_raw()
}

/// Parse the spelling of a source integer, including signed literals stored in
/// an argparse schema. Runtime conversion of a string argument stays decimal.
use imre_ast::numbers::parse_integer_literal;

/// # Safety
/// Both arguments must be live integer handles; the result is a new reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_binary(a: Word, b: Word, op: u32) -> Word {
    // SAFETY: both handles are borrowed by the ABI call.
    let (a, b) = unsafe { (Int::borrow(a), Int::borrow(b)) };
    finish(integer_binary(&a, &b, op).map(Int::into_raw), 1)
}

/// # Safety
/// Both inputs must be live integers. On success, `fields` receives two owned
/// integer handles and must point to two writable, aligned words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_divmod(a: usize, b: usize, fields: *mut [usize; 2]) -> i32 {
    // SAFETY: the caller roots both inputs through the call.
    let (a, b) = unsafe { (Int::borrow(a), Int::borrow(b)) };
    let pair = if let (Some(x), Some(y)) = (a.as_i128(), b.as_i128())
        && (x, y) != (i128::MIN, -1)
    {
        // Avoid materializing BigInt digits for the divisor and remainder.
        floor_divmod(&x, &y).map(|(q, r)| [prefix_words::scalar(q), prefix_words::scalar(r)])
    } else {
        floor_divmod(a.big().as_ref(), b.big().as_ref()).map(|(q, r)| [Int::new(q), Int::new(r)])
    };
    match pair {
        Ok(values) => {
            // SAFETY: the caller supplied space for both results.
            unsafe { fields.write(values.map(Int::into_raw)) };
            1
        }
        Err(error) => error.returning(0),
    }
}

/// Add a signed machine immediate without materializing a second Python integer.
///
/// # Safety
/// The caller roots a canonical integer for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_offset(word: usize, delta: i64) -> usize {
    // SAFETY: word is borrowed from the generated caller.
    let n = unsafe { Int::borrow(word) };
    if let Some(result) = n.as_i128().and_then(|x| x.checked_add(i128::from(delta))) {
        prefix_words::scalar(result).into_raw()
    } else {
        Int::new(n.big().as_ref() + delta).into_raw()
    }
}

/// Arithmetic shared by fixed-layout and runtime-discovered Python modules.
// Unlike add and multiply, a bitwise operation on two signed machine
// values cannot overflow. Handle the entire closed range together.
#[inline]
fn integer_bits(a: &Int, b: &Int, op: u32) -> Int {
    if let (Some(x), Some(y)) = (a.as_i128(), b.as_i128()) {
        return prefix_words::scalar(match op {
            5 => x & y,
            6 => x | y,
            _ => x ^ y,
        });
    }
    let (a, b) = (a.big(), b.big());
    Int::new(match op {
        5 => a.as_ref() & b.as_ref(),
        6 => a.as_ref() | b.as_ref(),
        _ => a.as_ref() ^ b.as_ref(),
    })
}

fn integer_binary(a: &Int, b: &Int, op: u32) -> Result<Int> {
    if matches!(op, 5..=7) {
        return Ok(integer_bits(a, b, op));
    }
    if op == 0 {
        return Ok(a.add(b));
    }
    if matches!(op, 8 | 9) {
        return integer_shift(a, b, op == 8);
    }
    if let (Some(x), Some(y)) = (a.as_small(), b.as_small()) {
        let result = match op {
            1 => x.checked_sub(y),
            2 => x.checked_mul(y),
            3 | 4 => return floor_division_result(&x, &y, op).map(Int::from),
            _ => fail("SystemError", "invalid integer operation"),
        };
        if let Some(value) = result.and_then(Int::small) {
            return Ok(value);
        }
    }
    // Wide handles include packed signed rows. Keep the operands in
    // registers when possible, including operations that narrow back to
    // an immediate. An overflowing signed result still needs BigInt.
    if let (Some(x), Some(y)) = (a.as_i128(), b.as_i128()) {
        let value = match op {
            1 => x.checked_sub(y),
            2 => x.checked_mul(y),
            3 | 4 if (x, y) != (i128::MIN, -1) => Some(floor_division_result(&x, &y, op)?),
            _ => None,
        };
        if let Some(value) = value {
            return Ok(prefix_words::scalar(value));
        }
    }
    let (a, b) = (a.big(), b.big());
    let result = match op {
        1 => a.as_ref() - b.as_ref(),
        2 => a.as_ref() * b.as_ref(),
        3 | 4 => floor_division_result(a.as_ref(), b.as_ref(), op)?,
        _ => fail("SystemError", "invalid integer operation"),
    };
    Ok(Int::new(result))
}

/// Python's remainder has the divisor's sign for both tagged and wide integers.
fn floor_divmod<T: num_integer::Integer>(a: &T, b: &T) -> Result<(T, T)> {
    if b.is_zero() {
        return Err(Error::new(Kind::ZeroDivisionError, "division by zero"));
    }
    Ok(a.div_mod_floor(b))
}

fn floor_division_result<T: num_integer::Integer>(a: &T, b: &T, op: u32) -> Result<T> {
    let (quotient, remainder) = floor_divmod(a, b)?;
    Ok(if op == 3 { quotient } else { remainder })
}

/// Validate indexed selection arguments before narrowing the requested count.
fn selection_fits(n: &BigInt, k: &BigInt) -> Result<bool> {
    if n.is_negative() {
        return Err(Error::new(
            Kind::ValueError,
            "n must be a non-negative integer",
        ));
    }
    if k.is_negative() {
        return Err(Error::new(
            Kind::ValueError,
            "k must be a non-negative integer",
        ));
    }
    Ok(k <= n)
}

/// Compute math.comb for either entry point after both arguments have been indexed.
fn integer_comb(n: &Int, k: &Int) -> Result<Int> {
    let (n, k) = (n.big(), k.big());
    if !selection_fits(&n, &k)? {
        return Ok(Int::from(0));
    }
    let complement = n.as_ref() - k.as_ref();
    let steps = k.into_owned().min(complement).to_i64().ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            "min(n - k, k) must not exceed 9223372036854775807",
        )
    })?;
    // C(n, d) = C(n, d - 1) * (n - d + 1) / d. The division is exact,
    // and the unbounded product does not need a GCD to prevent overflow.
    let mut factor = n.into_owned();
    let mut result = BigInt::from(1);
    for divisor in 1..=steps {
        result *= &factor;
        result /= divisor;
        factor -= 1;
    }
    Ok(Int::new(result))
}

/// # Safety
/// Both arguments borrow live integer handles. A successful return owns its integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_comb(n: Word, k: Word) -> Word {
    // SAFETY: the generated caller roots both arguments for this call.
    let (n, k) = unsafe { (Int::borrow(n), Int::borrow(k)) };
    finish(integer_comb(&n, &k).map(Int::into_raw), 1)
}

/// Multiply comparable-sized partial products, keeping a leaf in one word
/// whenever the bit length of its largest factor guarantees that it fits.
fn factorial_product(lo: u64, hi: u64) -> BigInt {
    let count = hi - lo + 1;
    let bits_per_factor = u64::BITS - hi.leading_zeros();
    if count <= u64::from(u64::BITS / bits_per_factor) {
        return BigInt::from((lo..=hi).product::<u64>());
    }
    let mid = lo + (hi - lo) / 2;
    factorial_product(lo, mid) * factorial_product(mid + 1, hi)
}

/// Multiply k descending factors, reusing the factorial product for word-sized endpoints.
fn falling_product(n: &BigInt, k: u64) -> BigInt {
    if k == 0 {
        return BigInt::from(1);
    }
    if k == 1 {
        return n.clone();
    }
    if let Some(hi) = n.to_u64() {
        return factorial_product(hi - (k - 1), hi);
    }
    let half = k / 2;
    falling_product(n, half) * falling_product(&(n - half), k - half)
}

fn integer_perm(n: &Int, k: &Int) -> Result<Int> {
    let (n, k) = (n.big(), k.big());
    if !selection_fits(&n, &k)? {
        return Ok(Int::from(0));
    }
    let k = k
        .to_i64()
        .ok_or_else(|| Error::new(Kind::OverflowError, "k must not exceed 9223372036854775807"))?;
    Ok(Int::new(falling_product(&n, k as u64)))
}

/// # Safety
/// Both operands borrow live integer handles. A successful return owns its integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_perm(n: Word, k: Word) -> Word {
    // SAFETY: the generated caller roots both operands across this call.
    let (n, k) = unsafe { (Int::borrow(n), Int::borrow(k)) };
    finish(integer_perm(&n, &k).map(Int::into_raw), 1)
}

fn integer_factorial(n: &Int) -> Result<Int> {
    let n = n.big();
    if n.is_negative() {
        return Err(Error::new(
            Kind::ValueError,
            "factorial() not defined for negative values",
        ));
    }
    let max = std::ffi::c_long::MAX;
    let n = n
        .to_u64()
        .filter(|&value| value <= max as u64)
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                format!("factorial() argument should not exceed {max}"),
            )
        })?;
    Ok(Int::new(factorial_product(1, n.max(1))))
}

/// # Safety
/// The caller borrows a live integer handle. A successful return owns its integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_factorial(n: Word) -> Word {
    // SAFETY: the generated caller keeps the operand alive across the call.
    let n = unsafe { Int::borrow(n) };
    finish(integer_factorial(&n).map(Int::into_raw), 1)
}

/// Validates the count before zero shortcuts. Unbounded right shifts retain
/// the infinite sign extension; impossible left shifts follow CPython 3.14's
/// signed-64-bit bit-count limit without attempting an enormous allocation.
fn integer_shift(value: &Int, count: &Int, left: bool) -> Result<Int> {
    let shift = if let Some(count) = count.as_small() {
        if count < 0 {
            return Err(Error::new(Kind::ValueError, "negative shift count"));
        }
        Some(count as u64)
    } else {
        let count = count.big();
        if count.is_negative() {
            return Err(Error::new(Kind::ValueError, "negative shift count"));
        }
        count.to_u64()
    };
    if value.as_small() == Some(0) || shift == Some(0) {
        return Ok(value.clone());
    }
    if let Some(value) = value.as_small() {
        if !left {
            return Ok(Int::small(value >> shift.unwrap_or(u64::MAX).min(63)).unwrap());
        }
        if let Some(shift) = shift.filter(|&shift| shift < 63)
            && let Ok(result) = i64::try_from(i128::from(value) << shift)
            && let Some(result) = Int::small(result)
        {
            return Ok(result);
        }
    }
    let value = value.big();
    if !left {
        return Ok(if shift.is_none_or(|shift| shift >= value.bits()) {
            Int::small(-i64::from(value.is_negative())).unwrap()
        } else {
            Int::new(value.as_ref() >> shift.unwrap() as usize)
        });
    }
    let shift = shift
        .filter(|&shift| shift <= i64::MAX as u64)
        .ok_or_else(|| Error::new(Kind::OverflowError, "too many digits in integer"))?;
    // CPython's 64-bit limit counts 30-bit digits, including the carry digit
    // reserved before normalization. This also prevents native size overflow.
    let digits = value.bits().div_ceil(30) + shift / 30 + u64::from(shift % 30 != 0);
    if digits > (i64::MAX as u64 - 1) / 30 {
        return Err(Error::new(
            Kind::OverflowError,
            "too many digits in integer",
        ));
    }
    // On 32-bit targets a shift that passes the digit limit can still exceed usize.
    let shift = usize::try_from(shift)
        .map_err(|_| Error::new(Kind::OverflowError, "too many digits in integer"))?;
    Ok(Int::new(value.as_ref() << shift))
}

/// Return the population count of the magnitude of a canonical integer.
///
/// # Safety
/// The argument must be a rooted, canonical integer handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_bit_count(value: Word) -> Word {
    // SAFETY: the caller roots the handle through this nonreentrant read.
    unsafe { Int::borrow(value) }.bit_count().into_raw()
}

/// Returns the number of bits in the magnitude of a canonical integer.
///
/// # Safety
/// The argument must be a rooted, canonical integer handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_bit_length(value: Word) -> Word {
    // SAFETY: the caller roots the handle through this nonreentrant read.
    unsafe { Int::borrow(value) }.bit_length().into_raw()
}

/// # Safety
/// Both arguments must be live integer handles.
// Generated code compares small integers directly. Keep BigInt comparison code
// from inflating its hot callers during ThinLTO.
#[cold]
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_compare(a: Word, b: Word) -> i32 {
    // SAFETY: the ABI caller keeps both handles alive.
    let (a, b) = unsafe { (Int::borrow(a), Int::borrow(b)) };
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// # Safety
/// The argument must be a live integer handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_print_int(value: Word) {
    // SAFETY: the caller keeps the integer alive while it is formatted.
    let value = unsafe { Int::borrow(value) };
    if let Some(value) = value.as_small() {
        let mut digits = itoa::Buffer::new();
        output_text(digits.format(value));
    } else {
        output_text(&value.big().to_string());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_print_bool(value: u32) {
    output_text(if value == 0 { "False" } else { "True" });
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_print_none() {
    output_text("None");
}

/// Convert an integer coefficient without applying the int-to-string digit limit.
/// # Safety
/// The compiler roots the canonical integer handle for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_decimal_int_text(value: Word) -> *const Str {
    // SAFETY: the compiler keeps the integer alive throughout decimal construction.
    let value = unsafe { Int::borrow(value) };
    let text =
        integer_text::try_decimal_coefficient(&value).and_then(|text| StrOwner::try_new(text).ok());
    match text {
        Some(text) => StrOwner::into_raw(text),
        None => Error::memory_error().returning(std::ptr::null()),
    }
}

/// Formats an integer without changing its ownership or arbitrary precision.
///
/// # Safety
/// `value` must be a rooted canonical integer handle. Returns an owned string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_str(value: Word) -> *const Str {
    // SAFETY: the caller keeps the integer alive through formatting.
    let value = unsafe { Int::borrow(value) };
    match integer_text::decimal_string(&value).and_then(checked_owned_str) {
        Ok(text) => text,
        Err(error) => error.returning(std::ptr::null()),
    }
}

/// Transfer a freshly formatted string to generated code, preserving allocation failure.
fn checked_owned_str(text: Str) -> Result<*const Str> {
    StrOwner::try_new(text)
        .map(StrOwner::into_raw)
        .map_err(|_| Error::memory_error())
}

/// Returns an owned Python spelling for a compiler-validated boolean.
#[unsafe(no_mangle)]
pub extern "C" fn imre_bool_str(value: u32) -> *const Str {
    StrOwner::into_raw(StrOwner::new(Str::new(if value == 0 {
        "False"
    } else {
        "True"
    })))
}

/// Returns an owned string containing Python's None spelling.
#[unsafe(no_mangle)]
pub extern "C" fn imre_none_str() -> *const Str {
    StrOwner::into_raw(StrOwner::new(Str::new("None")))
}

/// # Safety
/// The compiler supplies immutable UTF-8 bytes that remain readable for
/// the program's lifetime. A zero-length span may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_static_literal(data: *const u8, length: Word) -> *const Str {
    let length = usize_of(length);
    // SAFETY: the compiler's string globals have static storage duration.
    let literal: &'static str = unsafe { text(data, length) };
    StrOwner::into_raw(if literal.len() <= 2 {
        objects::literal_string(literal)
    } else {
        StrOwner::new(Str::const_new(literal))
    })
}

/// # Safety
/// The argument must be a live string handle or null during slot cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_retain(value: *const Str) {
    if !value.is_null() {
        // SAFETY: the caller owns a live StrOwner reference.
        unsafe { StrOwner::increment_strong_count(value) };
    }
}

/// # Safety
/// Consumes one string reference, or accepts null during slot cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_release(value: *const Str) {
    if !value.is_null() {
        // SAFETY: the caller transfers one live StrOwner reference.
        unsafe { StrOwner::decrement_strong_count(value) };
    }
}

/// # Safety
/// The argument must be a live string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_print_str(value: *const Str) {
    // SAFETY: the caller roots this immutable string for the duration of the call.
    let text = unsafe { &*value };
    if let Err(error) = objects::stdio::write_line(text, || {
        // SAFETY: the caller roots this same string until the write returns.
        Ok(unsafe { StrOwner::acquire_word(value as Word) })
    }) {
        error.raise();
    }
}

/// # Safety
/// The argument must point to a rooted native string owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_len(value: *const Str) -> Word {
    // SAFETY: the caller roots this immutable string for the duration of the call.
    let owner = ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    Int::from_usize(string_cursor::length(&owner)).into_raw()
}

/// Tests emptiness without counting Unicode code points.
///
/// # Safety
/// The argument must be a live string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_truthy(value: *const Str) -> u32 {
    // SAFETY: the caller roots this immutable string for the duration of the call.
    u32::from(!unsafe { &*value }.is_empty())
}

/// # Safety
/// Both arguments must be live string handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_equal(a: *const Str, b: *const Str) -> u32 {
    // SAFETY: both immutable strings are rooted by the caller.
    u32::from(unsafe { *a == *b })
}

/// Compare exact strings in Python's lexicographic Unicode code-point order.
/// UTF-8 preserves that order under unsigned byte comparison.
///
/// # Safety
/// Both arguments must be live string handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_compare(left: *const Str, right: *const Str) -> i32 {
    // SAFETY: both immutable operands remain rooted for the comparison.
    unsafe { (&*left).as_str().cmp((&*right).as_str()) as i32 }
}

/// # Safety
/// Both words are absent zero or a rooted canonical integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_optional_int_equal(a: Word, b: Word) -> u32 {
    if a == 0 || b == 0 {
        return u32::from(a == b);
    }
    // SAFETY: both nonzero canonical inputs remain rooted through comparison.
    u32::from(unsafe { imre_int_compare(a, b) } == 0)
}

/// # Safety
/// Each argument must be null (Python `None`) or a live string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_optional_str_equal(a: Word, b: Word) -> u32 {
    if a == 0 || b == 0 {
        u32::from(a == b)
    } else {
        // SAFETY: both handles are non-null, rooted strings.
        unsafe { imre_str_equal(a as *const Str, b as *const Str) }
    }
}

/// Parses Python's base-ten text grammar with Unicode 16.0 decimal digits.
///
/// # Safety
/// The argument must be a live string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_parse(value: *const Str) -> Word {
    // SAFETY: the caller keeps the immutable string alive.
    let original = unsafe { &*value };
    finish(decimal_word(original), 1)
}

fn decimal_word(original: &str) -> Result<Word> {
    decimal_value(original).map(Int::into_raw)
}

fn decimal_value(original: &str) -> Result<Int> {
    if let Some(digit) = integer_text::single_decimal_digit(original) {
        return Ok(Int::from(i64::from(digit)));
    }
    parse_decimal_int_with_limit(original, integer_text::decimal_digit_limit())?
        .ok_or_else(|| integer_text::invalid_literal(original))
}

fn strip_split_source(source: &str, strip: i32) -> &str {
    let ch = char::from(strip as u8);
    match strip >> 8 {
        0 => source.trim_matches(ch),
        1 => source.trim_start_matches(ch),
        2 => source.trim_end_matches(ch),
        _ => source, // -1 for no trim
    }
}

fn split_int_list(source: &str, sep: u8, strip: i32) -> Result<*const List> {
    let source = strip_split_source(source, strip);
    let mut result = try_new_list(Vec::new()).map_err(|_| Error::allocation())?;
    let storage = &mut ListOwner::get_mut(&mut result).unwrap().0;
    let words = storage.words.0.get_mut();
    for field in source.split(char::from(sep)) {
        let value = decimal_value(field)?;
        if words.len() == words.capacity() && !grow_int_list(words, &storage.flags) {
            return Err(Error::allocation());
        }
        words.push(value);
    }
    Ok(ListOwner::into_raw(result))
}

/// # Safety
/// The caller roots an immutable string for the conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_parse_int_list(
    source: *const Str,
    sep: u32,
    strip: i32,
) -> *const List {
    // SAFETY: the source is live, and no slices escape the conversion.
    finish(
        split_int_list(unsafe { &*source }, sep as u8, strip),
        std::ptr::null(),
    )
}

/// # Safety
/// The caller roots a valid, immutable UTF-8 span for the conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_span_parse_int_list(
    data: *const u8,
    len: Word,
    sep: u32,
    strip: i32,
) -> *const List {
    // SAFETY: the inline line reader already validated this span.
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, crate::usize_of(len)))
    };
    finish(split_int_list(source, sep as u8, strip), std::ptr::null())
}

/// Unpacking a map pulls one extra item. A failed conversion of that item
/// wins over the arity error. A later field must never be converted.
fn unpack_mapped_ints(source: &str, out: &mut [MaybeUninit<Int>]) -> Result<Word> {
    let mut fields = objects::whitespace_words(source);
    let mut count = 0;
    for field in fields.by_ref().take(out.len() + 1) {
        let value = match decimal_value(field) {
            Ok(value) => value,
            Err(error) => {
                for slot in out.iter_mut().take(count) {
                    // SAFETY: one slot was initialized per preceding field.
                    unsafe { slot.assume_init_drop() };
                }
                return Err(error);
            }
        };
        if let Some(slot) = out.get_mut(count) {
            slot.write(value);
        }
        count += 1;
    }
    for slot in out.iter_mut().skip(count) {
        slot.write(Int::from(0));
    }
    Ok(Int::from_usize(count).into_raw())
}

/// # Safety
/// The caller roots an immutable string and lends disjoint aligned scratch
/// storage for up to eight integer words. Success transfers all slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_unpack_mapped_ints(
    source: *const Str,
    out: *mut Word,
    count: Word,
) -> Word {
    // SAFETY: the immutable source and the exclusive scratch do not overlap.
    let source = unsafe { &*source };
    // SAFETY: the caller lends this many exclusive, aligned output words.
    let out = unsafe { std::slice::from_raw_parts_mut(out.cast(), usize_of(count)) };
    finish(unpack_mapped_ints(source, out), 0)
}

/// # Safety
/// The caller roots a valid UTF-8 span and lends scratch storage as for
/// `imre_str_unpack_mapped_ints`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_span_unpack_mapped_ints(
    data: *const u8,
    len: Word,
    out: *mut Word,
    count: Word,
) -> Word {
    // SAFETY: the line reader validated the span, disjoint from scratch.
    let source =
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, usize_of(len))) };
    // SAFETY: the caller lends this many exclusive, aligned output words.
    let out = unsafe { std::slice::from_raw_parts_mut(out.cast(), usize_of(count)) };
    finish(unpack_mapped_ints(source, out), 0)
}

/// Convert even surplus fields before reporting the length. Only the prefix
/// is retained. On success the caller owns all scratch words, even for a short
/// row; on conversion failure no references escape.
fn unpack_split_ints(
    source: &str,
    sep: u8,
    strip: i32,
    out: &mut [MaybeUninit<Int>],
) -> Result<Word> {
    // Successful fields are nonempty, so their count fits the list length bound.
    if source.len() > MAX_LIST_LEN {
        return Err(Error::allocation());
    }
    let source = strip_split_source(source, strip);
    let bytes = source.as_bytes();
    let mut count = 0;
    let mut at = 0;
    loop {
        // Recognize and convert an entire unsigned field in one load. A
        // digit delimiter, a longer number or other Python integer syntax
        // requires the general splitter and decimal parser.
        let (end, value) = if !sep.is_ascii_digit()
            && let Some((n, value)) = short_decimal(bytes, at)
            && (at + n == bytes.len() || bytes[at + n] == sep)
        {
            (at + n, Int::from(value))
        } else {
            let rest = &source[at..];
            let field = rest.split_once(char::from(sep)).map_or(rest, |(s, _)| s);
            match decimal_value(field) {
                Ok(value) => (at + field.len(), value),
                Err(err) => {
                    for slot in out.iter_mut().take(count) {
                        // SAFETY: each preceding field initialized one prefix slot.
                        unsafe { slot.assume_init_drop() };
                    }
                    return Err(err);
                }
            }
        };
        if let Some(slot) = out.get_mut(count) {
            slot.write(value);
        }
        count += 1;
        if end == bytes.len() {
            break;
        }
        at = end + 1; // SplitIntList separators are ASCII.
    }
    for slot in out.iter_mut().skip(count) {
        slot.write(Int::from(0));
    }
    Ok(Int::from_usize(count).into_raw())
}

/// # Safety
/// The separator is ASCII. The caller roots a live string and lends disjoint, aligned scratch space
/// for `count` integer words. A nonzero result transfers all words to the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_unpack_ints(
    source: *const Str,
    sep: u32,
    strip: i32,
    out: *mut Word,
    count: Word,
) -> Word {
    // SAFETY: Int has transparent word layout and the scratch is exclusive.
    let out = unsafe { std::slice::from_raw_parts_mut(out.cast(), usize_of(count)) };
    // SAFETY: the caller roots the string separately from the output slots.
    let source = unsafe { &*source };
    finish(unpack_split_ints(source, sep as u8, strip, out), 0)
}

/// # Safety
/// The separator is ASCII. The caller roots an immutable UTF-8 span and lends scratch space as for
/// `imre_str_unpack_ints`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_span_unpack_ints(
    data: *const u8,
    len: Word,
    sep: u32,
    strip: i32,
    out: *mut Word,
    count: Word,
) -> Word {
    // SAFETY: the line reader validated the span. Int has transparent word layout.
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, crate::usize_of(len)))
    };
    // SAFETY: the caller lends exclusive storage for count transparent Int words.
    let out = unsafe { std::slice::from_raw_parts_mut(out.cast(), usize_of(count)) };
    finish(unpack_split_ints(source, sep as u8, strip, out), 0)
}

/// Decode one to eight leading ASCII digits without reading outside the line.
#[inline]
fn short_decimal(bytes: &[u8], at: usize) -> Option<(usize, i64)> {
    if bytes.len() < 8 || at == bytes.len() {
        return None;
    }
    let base = at.min(bytes.len() - 8);
    let word = u64::from_le_bytes(bytes[base..base + 8].try_into().unwrap()) >> ((at - base) * 8);
    let nondigits = (word.wrapping_add(0x4646_4646_4646_4646)
        | word.wrapping_sub(0x3030_3030_3030_3030))
        & 0x8080_8080_8080_8080;
    let count = (nondigits.trailing_zeros() / 8) as usize;
    if count == 0 {
        return None;
    }
    Some((count, decimal_digits_word(word, count)))
}

#[inline]
fn decimal_digits_word(word: u64, count: usize) -> i64 {
    // Right-align the digits and combine adjacent pairs, then groups of four.
    let digits = (word & 0x0f0f_0f0f_0f0f_0f0f) << (64 - 8 * count);
    let pairs = (digits.wrapping_mul(10).wrapping_add(digits >> 8)) & 0x00ff_00ff_00ff_00ff;
    let quads = (pairs.wrapping_mul(100).wrapping_add(pairs >> 16)) & 0x0000_ffff_0000_ffff;
    i64::from(quads.wrapping_mul(10_000).wrapping_add(quads >> 32) as u32)
}

/// Cache only short, valid, nonnegative ASCII integers. Zero is an unavailable
/// entry; its original bounds check and full Python conversion run on demand.
///
/// # Safety
/// The source is rooted, mask uses at most eight bits, and output has one
/// writable native word through the highest selected bit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_prepare_int_fields(
    source: *const Str,
    output: *mut Word,
    mask: u32,
) {
    // SAFETY: the immutable source and output are rooted as required above.
    unsafe { prepare_int_fields((&*source).as_bytes(), output, mask) };
}

/// # Safety
/// The compiler roots the entire UTF-8 span and provides one word per field
/// through the highest selected bit of the eight-bit mask.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_span_prepare_int_fields(
    data: *const u8,
    len: Word,
    output: *mut Word,
    mask: u32,
) {
    let len = usize_of(len);
    // SAFETY: the span and field array are valid for the duration of the call.
    unsafe { prepare_int_fields(std::slice::from_raw_parts(data, len), output, mask) };
}

/// Classify a short, space/newline-delimited ASCII record in two vector
/// loads. Other whitespace and Unicode use the full tokenizer below.
#[cfg(target_arch = "x86_64")]
fn short_record_fields(bytes: &[u8], slots: &mut [Word], mask: u32) -> bool {
    use std::arch::x86_64::*;
    let n = bytes.len();
    if !(16..=32).contains(&n) {
        return false;
    }
    // SAFETY: SSE2 is baseline on x86-64, and each 16-byte load is in bounds.
    let (spaces, digits) = unsafe {
        #[inline]
        unsafe fn classify(ptr: *const u8) -> (u32, u32, bool) {
            // SAFETY: each caller passes a readable 16-byte window on x86-64.
            unsafe {
                let v = _mm_loadu_si128(ptr.cast());
                let spaces = _mm_or_si128(
                    _mm_cmpeq_epi8(v, _mm_set1_epi8(32)),
                    _mm_cmpeq_epi8(v, _mm_set1_epi8(10)),
                );
                let control = _mm_cmpgt_epi8(_mm_set1_epi8(33), v);
                let other = _mm_movemask_epi8(_mm_andnot_si128(spaces, control));
                let digits = _mm_and_si128(
                    _mm_cmpgt_epi8(v, _mm_set1_epi8(47)),
                    _mm_cmpgt_epi8(_mm_set1_epi8(58), v),
                );
                (
                    _mm_movemask_epi8(spaces) as u32,
                    _mm_movemask_epi8(digits) as u32,
                    other == 0,
                )
            }
        }
        let (w1, d1, ok1) = classify(bytes.as_ptr());
        let (w2, d2, ok2) = classify(bytes.as_ptr().add(n - 16));
        if !(ok1 && ok2) {
            return false;
        }
        (w1 | (w2 << (n - 16)), d1 | (d2 << (n - 16)))
    };
    let words = !spaces & (u32::MAX >> (32 - n));
    let mut first = words & !(words << 1);
    let mut last = words & !(words >> 1);
    for (field, slot) in slots.iter_mut().enumerate() {
        if first == 0 {
            break;
        }
        let begin = first.trailing_zeros() as usize;
        let end = last.trailing_zeros() as usize + 1;
        first &= first - 1;
        last &= last - 1;
        let width = end - begin;
        if (mask >> field) & 1 == 0 || width > 8 {
            continue;
        }
        let selected = ((1u32 << width) - 1) << begin;
        if digits & selected != selected {
            continue;
        }
        let base = begin.min(n - 8);
        let word =
            u64::from_le_bytes(bytes[base..base + 8].try_into().unwrap()) >> ((begin - base) * 8);
        *slot = Int::small(decimal_digits_word(word, width))
            .unwrap()
            .into_raw();
    }
    true
}

unsafe fn prepare_int_fields(bytes: &[u8], output: *mut Word, mask: u32) {
    let len = (u32::BITS - mask.leading_zeros()) as usize;
    // SAFETY: both callers supply the complete field prefix.
    let slots = unsafe {
        output.write_bytes(0, len);
        std::slice::from_raw_parts_mut(output, len)
    };
    #[cfg(target_arch = "x86_64")]
    if short_record_fields(bytes, slots, mask) {
        return;
    }
    let whitespace = |b| matches!(b, b' ' | 9..=13 | 28..=31);
    let mut at = 0;
    for (field, slot) in slots.iter_mut().enumerate() {
        while at < bytes.len() && whitespace(bytes[at]) {
            at += 1;
        }
        if at == bytes.len() {
            break;
        }
        if mask & (1 << field) != 0 {
            let negative = bytes[at] == b'-';
            at += usize::from(negative || bytes[at] == b'+');
            let start = at;
            if let Some((count, number)) = short_decimal(bytes, at) {
                let end = at + count;
                if end == bytes.len() || whitespace(bytes[end]) {
                    *slot = Int::small(if negative { -number } else { number })
                        .unwrap()
                        .into_raw();
                    at = end;
                    continue;
                }
            }
            let mut magnitude = 0_i64;
            while let Some(&byte) = bytes.get(at) {
                let digit = byte.wrapping_sub(b'0');
                if digit > 9 {
                    break;
                }
                magnitude = magnitude.wrapping_mul(10).wrapping_add(i64::from(digit));
                at += 1;
            }
            if at == bytes.len() || whitespace(bytes[at]) {
                if (1..=18).contains(&(at - start)) {
                    let number = if negative { -magnitude } else { magnitude };
                    *slot = Int::small(number).unwrap().into_raw();
                }
                continue;
            }
        }
        // Non-ASCII whitespace can change field numbering. Already completed
        // ASCII fields are valid; this field and later ones use Python parsing.
        while at < bytes.len() && !whitespace(bytes[at]) {
            if !bytes[at].is_ascii() {
                return;
            }
            at += 1;
        }
    }
}

/// Parses one selected field of a whitespace split. Both the bounds check and
/// conversion run when the original subscript would have been evaluated.
///
/// # Safety
/// The caller roots the exact, immutable string for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_split_int_field(value: *const Str, index: u32) -> Word {
    // SAFETY: the immutable source owns every field slice for the duration of parsing.
    split_integer_field(unsafe { &*value }, index)
}

/// # Safety
/// The caller roots this valid UTF-8 span through the Python integer conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_span_split_int_field(data: *const u8, len: Word, index: u32) -> Word {
    let len = usize_of(len);
    // SAFETY: the span is copied from a successfully decoded line.
    let text = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, len)) };
    split_integer_field(text, index)
}

fn split_integer_field(source: &str, index: u32) -> Word {
    let field = if source.is_ascii() {
        // Python also splits at vertical tab and the four information separators.
        source
            .as_bytes()
            .split(|byte| matches!(byte, b' ' | 9..=13 | 28..=31))
            .filter(|field| !field.is_empty())
            .nth(index as usize)
            .map(|bytes| {
                // SAFETY: this branch checked that every input byte is ASCII.
                unsafe { std::str::from_utf8_unchecked(bytes) }
            })
    } else {
        source
            .split(objects::python_whitespace)
            .filter(|field| !field.is_empty())
            .nth(index as usize)
    };
    finish(field.ok_or_else(Error::index).and_then(decimal_word), 1)
}

/// Parses a decimal integer without setting a pending Python exception. Callers
/// such as argparse can report conversion failures in their own error context.
fn parse_decimal_int(original: &str) -> Result<Option<Int>> {
    // These internal consumers validate the limit themselves or restore an existing integer.
    parse_decimal_int_with_limit(original, 0)
}

fn parse_decimal_int_with_limit(original: &str, limit: u32) -> Result<Option<Int>> {
    parse_decimal_with(original, limit, Int::small, |source| {
        BigInt::parse_bytes(source.as_bytes(), 10)
            .map(Int::try_new)
            .transpose()
            .map_err(|_| Error::allocation())
    })
}

fn parse_decimal_with<T>(
    original: &str,
    limit: u32,
    small_value: impl Fn(i64) -> Option<T>,
    wide: impl FnOnce(&str) -> Result<Option<T>>,
) -> Result<Option<T>> {
    // A short ASCII integer needs no normalization. Its byte length also bounds
    // its digit count, including leading zeros.
    if (limit == 0 || original.len() <= limit as usize)
        && let Ok(value) = original.parse::<i64>()
        && let Some(value) = small_value(value)
    {
        return Ok(Some(value));
    }
    // CPython checks the prefix digit limit before detecting an embedded NUL.
    let (input, embedded_nul) = original
        .split_once('\0')
        .map_or((original, false), |(prefix, _)| (prefix, true));
    let source = input.trim();
    let source = if source.is_ascii() {
        Cow::Borrowed(source)
    } else {
        let mut normalized = String::new();
        normalized
            .try_reserve_exact(source.len())
            .map_err(|_| Error::allocation())?;
        for character in source.chars() {
            if character.is_ascii() {
                normalized.push(character);
            } else {
                let Some(digit) = integer_text::decimal_digit(character) else {
                    return Ok(None);
                };
                normalized.push(char::from(b'0' + digit));
            }
        }
        Cow::Owned(normalized)
    };
    let digits = source.strip_prefix(['+', '-']).unwrap_or(&source);
    let small = source.parse::<i64>().ok().and_then(small_value);
    if small.is_none()
        && (digits.is_empty()
            || digits.starts_with('_')
            || digits.ends_with('_')
            || digits.contains("__")
            || !digits.bytes().all(|c| c.is_ascii_digit() || c == b'_'))
    {
        return Ok(None);
    }
    integer_text::check_input_digits(digits, limit)?;
    if embedded_nul {
        return Ok(None);
    }
    if let Some(value) = small {
        return Ok(Some(value));
    }
    wide(&source)
}

fn finish_input(line: Result<Str>) -> *const Str {
    finish(
        line.and_then(|line| {
            StrOwner::try_new(line)
                .map(StrOwner::into_raw)
                .map_err(|_| Error::allocation())
        }),
        std::ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_input() -> *const Str {
    finish_input(objects::stdio::input())
}

/// Return an owned TextIO to the compiler's temporary scope before str(prompt).
#[unsafe(no_mangle)]
pub extern "C" fn imre_input_select_stdout() -> *const objects::Object {
    finish(
        objects::stdio::select_input_output().map(ObjectOwner::into_raw),
        std::ptr::null(),
    )
}

/// # Safety
/// The caller keeps the selected native stdout and converted string alive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_input_finish(
    output: *const objects::Object,
    prompt: *const Str,
) -> *const Str {
    // SAFETY: both borrowed words have the native layouts declared above.
    let (file, prompt) = unsafe {
        (
            ObjectOwner::acquire_word(output as Word),
            StrOwner::acquire_word(prompt as Word),
        )
    };
    finish_input(objects::stdio::input_with_output(file, prompt))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_list_new() -> *const List {
    new_list(Vec::new())
}

/// Test an optional integer against a homogeneous integer list. Small integers
/// are canonical words; only two distinct heap integers need a value comparison.
///
/// # Safety
/// The caller roots the list and its optional integer (zero represents None).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_list_contains(needle: Word, list: *const List) -> u32 {
    if needle == 0 {
        return 0;
    }
    // SAFETY: neither the list scan nor integer equality can reenter or mutate it.
    unsafe {
        u32::from((&*list).0.with(|values| {
            values.iter().any(|v| {
                v.0 == needle || ((v.0 | needle) & 1 == 0 && imre_int_compare(v.0, needle) == 0)
            })
        }))
    }
}

/// # Safety
/// The argument must be a live list handle or null during slot cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_retain(value: *const List) {
    if !value.is_null() {
        // SAFETY: the caller owns a live list reference.
        unsafe { ListOwner::increment_strong_count(value) };
    }
}

/// # Safety
/// Consumes one list reference, or accepts null during slot cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_release(value: *const List) {
    if !value.is_null() {
        // SAFETY: the caller transfers one live list reference.
        recycle_list_header(unsafe { ListOwner::from_raw(value) });
    }
}

/// Converts an index before a storage borrow, without truncating large integers.
#[inline]
fn signed_index(value: &Int) -> Option<isize> {
    if let Some(raw) = value.as_small().and_then(|n| isize::try_from(n).ok()) {
        Some(raw)
    } else {
        big_index(&value.big())
    }
}

fn decode_index(value: &Int) -> Result<isize> {
    signed_index(value).ok_or_else(Error::index)
}

/// Subscription reports an unrepresentable Python index before checking bounds.
fn list_subscript_index(value: &Int) -> Result<isize> {
    signed_index(value).ok_or_else(unrepresentable_subscript)
}

/// Build the shared list and tuple IndexError for an unrepresentable Python index.
#[cold]
fn unrepresentable_subscript() -> Error {
    Error::new(
        Kind::IndexError,
        "cannot fit 'int' into an index-sized integer",
    )
}

#[inline]
fn normalized_index(raw: isize, length: usize) -> Option<usize> {
    // An underflow wraps above length, so the same bounds check rejects it.
    let at = if raw < 0 {
        length.wrapping_add_signed(raw)
    } else {
        raw as usize
    };
    (at < length).then_some(at)
}

/// Normalizes negative list indices and rejects out-of-bounds accesses.
#[inline]
fn index(raw: isize, length: usize) -> Result<usize> {
    normalized_index(raw, length).ok_or_else(Error::index)
}

#[inline]
fn assignment_index(raw: isize, length: usize) -> Result<usize> {
    normalized_index(raw, length).ok_or_else(Error::assignment_index)
}

/// Returns a bounded fixed-tuple field offset, or sets IndexError before the load.
///
/// # Safety
/// The caller roots the exact integer and supplies the tuple's real length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tuple_index(word: Word, length: Word) -> Word {
    let length = usize_of(length);
    // SAFETY: the generated call preserves the exact integer for this conversion.
    let value = unsafe { Int::borrow(word) };
    let Some(raw) = signed_index(&value) else {
        return unrepresentable_subscript().returning(0);
    };
    normalized_index(raw, length).map_or_else(
        || Error::new(Kind::IndexError, "tuple index out of range").returning(0),
        |at| at as Word,
    )
}

/// Keeps arbitrary-precision conversion out of the common indexed-access path.
#[cold]
#[inline(never)]
fn big_index(value: &BigInt) -> Option<isize> {
    value.to_isize()
}

/// Empty an integer list in place, detaching its allocation before releasing owners.
///
/// # Safety
/// The caller roots a live integer list for the duration of the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_clear(list: *const List) {
    // SAFETY: the handle stays rooted; the exclusive borrow only moves its buffer.
    let list = unsafe { &*list };
    // SAFETY: no element is destroyed while the storage is borrowed.
    let previous = unsafe {
        list.0.with_mut(|values| {
            (list.0.flags.get() & SORTING_EMPTY == 0).then(|| std::mem::take(values))
        })
    };
    if let Some(mut values) = previous {
        list.release_range_hint();
        while let Some(value) = values.pop() {
            drop(value);
        }
    }
}

/// Reverse the tagged integer words in place without changing any owner.
///
/// # Safety
/// The caller keeps this list rooted for the duration of the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_reverse(list: *const List) {
    // SAFETY: only swaps within the buffer occur under the exclusive borrow.
    unsafe { (&*list).0.with_mut(|values| values.reverse()) };
}

/// Returns an owned nonzero integer word, or raw zero with a pending error.
///
/// # Safety
/// The arguments must be live list and integer handles, respectively.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_get(list: *const List, at: Word) -> Word {
    // SAFETY: both handles are rooted and cloning the integer cannot reenter.
    unsafe { read_int_item(list, at, |item| item.clone().into_raw()) }
}

/// Borrows a nonzero integer word at a Python index, or returns zero on error.
///
/// # Safety
/// The caller roots both handles for the lookup and keeps the list rooted and
/// the selected element in place until the borrowed word has been consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_borrow(list: *const List, at: Word) -> Word {
    // SAFETY: the caller keeps the selected word live after this lookup.
    unsafe { read_int_item(list, at, |item| item.0) }
}

/// Acquire the word on the successful edge so owned reads need no second check.
///
/// # Safety
/// Both handles must be rooted and `read` must not reenter or mutate the list.
unsafe fn read_int_item(list: *const List, at: Word, read: impl FnOnce(&Int) -> Word) -> Word {
    // Even negative indices within MAX_LIST_LEN fit a tagged integer.
    // SAFETY: the caller roots the index for this access.
    if let Some(index) = unsafe { Int::borrow(at) }
        .as_small()
        .and_then(|n| isize::try_from(n).ok())
    {
        // SAFETY: the short read cannot invoke user code or resize the list.
        let item = unsafe {
            (&*list).0.with(|items| {
                let items = items.as_slice();
                normalized_index(index, items.len()).map(|index| read(&items[index]))
            })
        };
        if let Some(item) = item {
            return item;
        }
    }
    // SAFETY: the invalid index remains rooted while distinguishing overflow.
    unsafe { imre_list_index_error(at, 0) };
    0
}

/// Reads an element using a compiler-proven nonnegative, decoded index.
/// Returns an owned nonzero integer word, or raw zero with a pending error.
///
/// # Safety
/// `list` must be a rooted list handle. `at` is the exact mathematical index,
/// represented without truncation as a native unsigned integer, not a tagged
/// integer handle. The compiler must prove nonnegativity before selecting this
/// entry point; bounds are still checked, and the result owns one reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_get_index(list: *const List, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: the caller roots the list, and the owned clone cannot reenter.
    let owned = unsafe { (&*list).0.with(|items| items.get(at).cloned()) };
    owned.map_or_else(decoded_index_error, Int::into_raw)
}

/// Borrows an integer word without retaining it or exposing list storage.
/// Returns a nonzero borrowed word, or raw zero with a pending error.
///
/// # Safety
/// `list` must remain rooted, and its selected element must not be replaced or
/// removed until the returned word has been consumed. The result is a borrowed
/// canonical integer handle, not an owned reference, and must not be released.
/// `at` must be the exact nonnegative native index described by
/// `imre_list_get_index`; current bounds are still checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_borrow_index(list: *const List, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: the caller roots the list and its element throughout consumption.
    // Only the word escapes this nonreentrant access, never a storage reference.
    let result = unsafe { (&*list).0.with(|items| items.get(at).map(|value| value.0)) };
    result.unwrap_or_else(decoded_index_error)
}

// Already decoded, so this failure can only be an out-of-bounds read.
#[cold]
fn decoded_index_error() -> Word {
    Error::index().returning(0)
}

/// Borrows a list element after the compiler has proved its current bounds.
///
/// # Safety
/// `list` must remain rooted, and `at` must be an exact decoded native index
/// strictly below the current length. No storage access may overlap this call.
/// The selected element must remain in place until the returned canonical word
/// is consumed. This does not acquire a reference; the word must not be released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_borrow_index_proven(list: *const List, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: the caller proves the index is in bounds and roots its element.
    // Only its borrowed word escapes this nonreentrant storage access.
    unsafe { (&*list).0.with(|values| values.get_unchecked(at).0) }
}

/// Borrows the contiguous, eight-byte-aligned tagged words in an integer list.
///
/// # Safety
/// Keep `list` rooted on its owning thread and exclude mutation through every
/// alias until the last read. The pointer is private to the proven loop and
/// must not cross a callback. Read only indices below the unchanged length.
/// Each word borrows its element. An empty list provides no readable words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_data_readonly(list: *const List) -> *const Word {
    // SAFETY: the whole-loop proof keeps these initialized elements live and
    // in place. Int is transparent over usize, so the pointer and stride agree.
    unsafe { (&*(*list).0.words.0.get()).as_ptr().cast() }
}

/// Report a proven invalid integer-list index without repeating the bounds check.
///
/// # Safety
/// The caller roots the index through conversion.
#[cold]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_index_error(word: Word, assignment: u32) {
    // SAFETY: converting the rooted integer cannot reenter Python.
    let at = unsafe { Int::borrow(word) };
    match list_subscript_index(&at) {
        Err(error) => error,
        Ok(_) if assignment != 0 => Error::assignment_index(),
        Ok(_) => Error::index(),
    }
    .raise();
}

/// Returns writable integer slots for a compiler-proven fixed-size loop.
///
/// # Safety
/// The caller roots this list, passes writable length storage, and excludes
/// resizing or reentrant operations while using the pointer. All stores
/// must acquire the incoming integer before releasing the displaced owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_update_view(list: *const List, length: *mut Word) -> *mut Word {
    // SAFETY: root and fixed size guarantee a stable address. For inline
    // storage derive the pointer from the cell, so opening an aliased view
    // does not invalidate a pointer derived from a temporary exclusive borrow.
    unsafe {
        let storage = &(*list).0;
        let base = storage.words.0.get();
        if !(*base).spilled() {
            storage.flags.set(storage.flags.get() & !WIDTH_PROOFS);
            length.write((*base).len() as Word);
            return base.with_addr((*base).as_ptr().addr()).cast();
        }
        storage.with_mut(|values| {
            length.write(values.len() as Word);
            values.as_mut_ptr().cast()
        })
    }
}

// The size bound on a list of words leaves its top bit free.
const UNCHECKED_WALK: Word = 1 << (Word::BITS - 1);

/// Borrow a fixed-size list for an integer-only walk. The sign bit of
/// the returned length requests the ordinary ownership-aware path.
/// Never sweep an arbitrarily large list for a short traversal.
///
/// # Safety
/// The same rules as imre_list_update_view apply. A fast store must
/// preserve the immediate tag. Before writing an arbitrary owner through
/// the pointer the caller must call imre_list_end_walk on its list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_walk_view(list: *const List, length: *mut Word) -> *mut Word {
    // SAFETY: the caller supplies a rooted fixed-size list.
    unsafe { walk_view(list, length, true) }
}

/// Test an existing proof without scanning the list. Short sequential
/// walks must remain proportional to the number of elements visited.
///
/// # Safety
/// Identical to imre_list_walk_view, including revocation on slow stores.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_cached_walk(list: *const List, length: *mut Word) -> *mut Word {
    // SAFETY: the caller supplies a rooted fixed-size list.
    unsafe { walk_view(list, length, false) }
}

#[inline(always)]
unsafe fn walk_view(list: *const List, length: *mut Word, scan: bool) -> *mut Word {
    // SAFETY: the rooted buffer is fixed and no access may reenter.
    unsafe {
        let storage = &(*list).0;
        let flags = storage.flags.get();
        let valid = flags & WIDTH_PROOFS != 0
            || scan
                && storage.with(|words| {
                    words.len() <= MAX_REUSED_LIST_CAPACITY
                        && words.iter().fold(1, |tags: Word, word| tags & word.0) & 1 != 0
                });
        let data = imre_list_update_view(list, length);
        if valid {
            // Opening a mutable view always ends the narrower i32 proof.
            storage.flags.set(storage.flags.get() | ALL_IMMEDIATE);
        } else {
            *length |= UNCHECKED_WALK;
        }
        data
    }
}

/// Revoke the cached proof before an ownership-aware write through a view.
///
/// # Safety
/// The caller keeps the list alive through the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_end_walk(list: *const List) {
    // SAFETY: the caller roots this list and only the flags are accessed.
    let flags = unsafe { &(*list).0.flags };
    flags.set(flags.get() & !WIDTH_PROOFS);
}

/// Returns one after replacement, or zero with a pending error and no mutation.
///
/// # Safety
/// The arguments must be live list and integer handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_set(list: *const List, at: Word, value: Word) -> u32 {
    // A nonnegative tagged index decodes to its unsigned shift. A negative
    // tag shifts above MAX_LIST_LEN and cannot select a slot. Test only the
    // two local tags, even when no whole-list proof has been established.
    // SAFETY: the caller roots both words. No conversion, allocation or
    // release occurs while the slice is exclusively borrowed.
    let storage = unsafe { &(*list).0 };
    if at & value & 1 != 0
        && storage.flags.get() & ALL_I32_LIST_VALUES == 0
        // SAFETY: the caller excludes concurrent access. Both immediate
        // tags preserve any weaker width proof and the list length.
        && unsafe { storage.words.with_mut(|items| {
            if let Some(slot) = items.get_mut(usize_of(at >> 1))
                && slot.0 & 1 != 0 {
                slot.0 = value;
                return true;
            }
            false
        }) }
    {
        return 1;
    }
    // SAFETY: the fast path left both the list and its proofs untouched.
    unsafe { set_int_item_checked(list, at, value) }
}

#[inline(never)]
unsafe fn set_int_item_checked(list: *const List, at: Word, value: Word) -> u32 {
    // Every valid positive or negative index fits a tagged word.
    // SAFETY: the caller roots the index throughout the lookup.
    if let Some(raw) = unsafe { Int::borrow(at) }
        .as_small()
        .and_then(|n| isize::try_from(n).ok())
    {
        // SAFETY: both handles are rooted and the lookup cannot reenter.
        if unsafe {
            replace_int_item(list, value, |items| {
                let index = normalized_index(raw, items.len())?;
                Some(&mut items[index])
            })
        } {
            return 1;
        }
    }
    // SAFETY: the rooted index distinguishes overflow from an invalid slot.
    unsafe { imre_list_index_error(at, 1) };
    0
}

/// The caller roots both handles and supplies a nonreentrant slot lookup.
#[inline]
unsafe fn replace_int_item(
    list: *const List,
    value: Word,
    lookup: impl FnOnce(&mut [Int]) -> Option<&mut Int>,
) -> bool {
    // SAFETY: acquire the new owner before overwriting a possibly aliased
    // slot. Release the displaced owner only after exclusive access ends.
    let old = unsafe {
        let value = Int::borrow(value);
        (&*list).0.replace_slot(value.0 & 1 != 0, |items| {
            lookup(items).map(|slot| std::mem::replace(slot, (*value).clone()))
        })
    };
    old.is_some()
}

/// Add to one integer slot, reporting the same error as the initial read.
/// Returns one on success or zero with a pending error.
///
/// # Safety
/// The caller roots all three handles. Evaluating the addend before the
/// subscript check must be unobservable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_add_at(list: *const List, at: Word, addend: Word) -> u32 {
    // Every valid index, including a negative one, fits a tagged integer.
    // SAFETY: the caller roots the index.
    if let Some(raw) = unsafe { Int::borrow(at) }
        .as_small()
        .and_then(|n| isize::try_from(n).ok())
    {
        // SAFETY: the addend is rooted and integer addition cannot reenter.
        // Return the displaced owner to release it outside the exclusive borrow.
        let old = unsafe {
            let addend = Int::borrow(addend);
            let storage = &(*list).0;
            let proven = storage.flags.get() & WIDTH_PROOFS != 0;
            storage.with_slots_mut(|items| {
                let at = normalized_index(raw, items.len())?;
                let slot = &mut items[at];
                // Keep the slot's tag. Signed overflow means the sum needs wide digits.
                let sum = if slot.0 & addend.0 & 1 != 0
                    && let Some(word) = (slot.0 as i64).checked_add((addend.0 as i64) - 1)
                {
                    Int(word as Word)
                } else {
                    std::hint::cold_path();
                    slot.add(&addend)
                };
                if proven && sum.0 & 1 != 0 {
                    storage.flags.set(storage.flags.get() | ALL_IMMEDIATE);
                }
                Some(std::mem::replace(slot, sum))
            })
        };
        if old.is_some() {
            return 1;
        }
    }
    // SAFETY: the invalid index remains rooted while distinguishing overflow.
    unsafe { imre_list_index_error(at, 0) };
    0
}

/// Replaces an element using a compiler-proven nonnegative, decoded index.
/// Returns one after replacement, or zero with a pending error and no mutation.
///
/// # Safety
/// `list` and `value` must be rooted list and integer handles. `at` must be the
/// exact nonnegative native index described by `imre_list_get_index`. Bounds are
/// checked at this call, including after any intervening mutation through an
/// alias. The replacement is acquired before the displaced owner is released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_set_index(list: *const List, at: Word, value: Word) -> u32 {
    let at = usize_of(at);
    // SAFETY: both handles are rooted and the lookup cannot reenter.
    if unsafe { replace_int_item(list, value, |items| items.get_mut(at)) } {
        1
    } else {
        decoded_assignment_error()
    }
}

#[cold]
fn decoded_assignment_error() -> u32 {
    Error::assignment_index().returning(0)
}

/// Copies an element within one list, acquiring the source before replacement.
/// Returns one after replacement, or zero with a pending error and no mutation.
///
/// # Safety
/// `list` must be rooted. Both indices must be exact nonnegative native indices,
/// as described by `imre_list_get_index`. The source is checked and acquired
/// before the destination is checked, preserving assignment's evaluation order.
/// The displaced owner is released only after mutable storage access ends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_copy_index(
    list: *const List,
    destination: Word,
    source: Word,
) -> u32 {
    let (destination, source) = (usize_of(destination), usize_of(source));
    let mut copied = None;
    // SAFETY: the caller roots the list; cloning cannot reenter, and only the
    // displaced owner escapes this exclusive access. Self-copy acquires first.
    let old = unsafe {
        // Copying within the same buffer preserves both width proofs.
        (&*list).0.words.with_mut(|list| {
            copied = Some(list.get(source).ok_or_else(Error::index)?.clone());
            let slot = list
                .get_mut(destination)
                .ok_or_else(Error::assignment_index)?;
            Ok(std::mem::replace(slot, copied.take().unwrap()))
        })
    };
    // A failed destination check also releases the acquired source only here,
    // after exclusive storage access has ended.
    drop(copied);
    finish(
        old.map(|old| {
            drop(old);
            1
        }),
        0,
    )
}

/// Reuse the most recently emptied list buffer for a first spill. Charge
/// oversized capacity to the same live-slot budget as a loop reservation.
fn take_initial_list_buffer(hint: &Cell<usize>) -> Vec<Int> {
    RANGE_HINT_SLOTS
        .try_with(|used| {
            let other = used.get() - (hint.get() & HINT_SLOTS);
            let available = MAX_LIVE_RANGE_HINT_SLOTS - other;
            // The spill needs a free slot beyond the inline elements.
            let buffer = take_cached_list_buffer(|buffers| {
                buffers.iter().position(|buffer| {
                    let slots = buffer.capacity();
                    slots > INLINE_INTS && (slots <= 2 * INLINE_INTS || slots <= available)
                })
            });
            let charge = if buffer.capacity() > 2 * INLINE_INTS {
                buffer.capacity()
            } else {
                0
            };
            used.set(other + charge);
            hint.set((hint.get() & SORTING_EMPTY) | charge);
            buffer
        })
        .unwrap_or_default()
}

/// Grow a full integer list into a cached allocation when one fits its next capacity.
#[inline(never)]
fn grow_int_list(list: &mut IntWords, hint: &Cell<usize>) -> bool {
    let mut buffer = if !list.spilled() {
        take_initial_list_buffer(hint)
    } else {
        take_list_buffer(list.len().saturating_mul(2).max(4))
    };
    if buffer.capacity() == 0 {
        return list.try_reserve(1).is_ok();
    }
    buffer.extend(list.drain(..));
    let old = std::mem::replace(list, IntWords::from_vec(buffer));
    if old.spilled() {
        recycle_list_buffer(&mut old.into_vec());
    }
    true
}

#[inline(always)]
fn try_append_int(list: &mut IntWords, value: &Int, hint: &Cell<usize>) -> bool {
    push_int(list, hint, || value.clone())
}

#[inline(always)]
fn push_int(list: &mut IntWords, hint: &Cell<usize>, acquire: impl FnOnce() -> Int) -> bool {
    if list.len() < list.capacity() {
        list.push(acquire());
        return true;
    }
    append_after_growth(list, hint, acquire)
}

#[cold]
fn append_after_growth(
    list: &mut IntWords,
    hint: &Cell<usize>,
    acquire: impl FnOnce() -> Int,
) -> bool {
    if !grow_int_list(list, hint) {
        objects::exceptions::sequence_allocation_failed();
        return false;
    }
    list.push(acquire());
    true
}

/// # Safety
/// The arguments must be live list and integer handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_append(list: *const List, value: Word) -> i32 {
    // SAFETY: the caller roots both handles; allocation and acquisition cannot
    // reenter the runtime, and no storage reference escapes the closure.
    unsafe {
        let value = Int::borrow(value);
        let owner = &*list;
        // An immediate integer owns no allocation. Ordinary appends do
        // not need the post-mutation checks for a detached sort buffer
        // or the invalidation of a cached width proof.
        if value.as_small().is_some() && owner.0.flags.get() & !HINT_SLOTS == 0 {
            return owner.0.words.with_mut(|words| {
                if words.len() == words.capacity() {
                    return i32::from(append_after_growth(words, &owner.0.flags, || Int(value.0)));
                }
                words.push(Int(value.0));
                1
            });
        }
        owner
            .0
            .with_mut(|list| i32::from(try_append_int(list, &value, &owner.0.flags)))
    }
}

/// # Safety
/// Both operands are live. Nonzero status transfers the integer owner to the
/// list. On error the caller still owns the integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_append_owned(list: *const List, value: Word) -> i32 {
    // SAFETY: the caller roots the list. Growth and insertion cannot
    // reenter the runtime, and no reference to list storage escapes.
    unsafe {
        let owner = &*list;
        owner
            .0
            .with_mut(|list| i32::from(push_int(list, &owner.0.flags, || Int(value))))
    }
}

/// list.insert and list.pop parse their argument as a Py_ssize_t.
fn method_index(index: &Int) -> Result<isize> {
    signed_index(index).ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C ssize_t",
        )
    })
}

/// list.insert clamps a machine-sized index, but rejects a larger Python int.
fn insert_index(index: &Int, len: usize) -> Result<usize> {
    let at = method_index(index)?;
    Ok(if at < 0 {
        len.saturating_add_signed(at)
    } else {
        len.min(at as usize)
    })
}

/// # Safety
/// The caller roots an integer list and both integer arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_insert(list: *const List, index: Word, value: Word) {
    // SAFETY: growth and moving the suffix cannot invoke user code.
    let result = unsafe {
        let owner = &*list;
        owner.0.with_mut(|words| {
            let at = insert_index(&Int::borrow(index), words.len())?;
            if try_append_int(words, &Int::borrow(value), &owner.0.flags) {
                words[at..].rotate_right(1);
            }
            Ok(())
        })
    };
    finish(result, ());
}

/// Spare storage borrowed by a checked loop that appends immediate integers.
#[repr(C)]
pub struct ListAppendWindow {
    owner: *const List,
    next: *mut Int,
    end: *mut Int,
}

/// Records the allocation of a rooted list whose last word is immediate.
///
/// # Safety
/// The exact list must end in an immediate integer. Keep it rooted and do not
/// resize or inspect it through another handle
/// until the written prefix has been committed. The window must be writable.
unsafe fn open_list_append_window(list: *const List, window: *mut ListAppendWindow) {
    // SAFETY: the caller holds the exact list across this window.
    unsafe {
        (&*list).0.with_mut(|words| {
            let data = words.as_mut_ptr();
            window.write(ListAppendWindow {
                owner: list,
                next: data.add(words.len()),
                end: data.add(words.capacity()),
            });
        });
    }
}

/// Opens the existing allocation only when it covers the loop's upper write bound.
///
/// # Safety
/// The exact list must be rooted and the writable window closed. On success
/// only immediate integers may be written before the initialized prefix is committed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_try_open_append_window(
    list: *const List,
    remaining: Word,
    window: *mut ListAppendWindow,
) -> i32 {
    let remaining = usize_of(remaining);
    // SAFETY: the caller proves exclusive access for the duration of this window.
    unsafe {
        let Some(owner) = list.as_ref() else { return 0 };
        owner.0.with_mut(|words| {
            if words.capacity() - words.len() < remaining
                || !words
                    .last()
                    .and_then(Int::as_small)
                    .is_some_and(|value| i32::try_from(value).is_ok())
            {
                return 0;
            }
            let data = words.as_mut_ptr();
            window.write(ListAppendWindow {
                owner: list,
                next: data.add(words.len()),
                end: data.add(words.capacity()),
            });
            1
        })
    }
}

/// Appends through the ordinary list API, then borrows the resulting allocation.
///
/// # Safety
/// Both handles must be live. The writable window must be closed and the list
/// must remain rooted and exclusively accessed until its window is committed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_append_open_window(
    list: *const List,
    word: Word,
    window: *mut ListAppendWindow,
) -> i32 {
    // SAFETY: the caller supplies rooted values and a closed writable window.
    unsafe {
        let status = imre_list_append(list, word);
        if status != 0 && word & 1 != 0 {
            open_list_append_window(list, window);
        }
        status
    }
}

/// Reads the ordinary last element and borrows the allocation for an immediate tail.
/// Returns an owned nonzero integer word, or raw zero with a pending index error.
///
/// # Safety
/// The list and closed window must be live. After a successful immediate read,
/// keep the list rooted and use the window until publishing any buffered words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_tail_open_window(
    list: *const List,
    window: *mut ListAppendWindow,
) -> Word {
    // SAFETY: Word::MAX is the canonical tagged representation of -1.
    unsafe {
        let word = imre_list_get(list, Word::MAX);
        if word & 1 != 0 {
            open_list_append_window(list, window);
        }
        word
    }
}

/// Publishes the initialized prefix of a list's borrowed spare capacity.
///
/// # Safety
/// The matching list and allocation must still be live. Every word from the
/// end of the previously visible prefix up to next must be an initialized immediate integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_commit_append_window(window: *mut ListAppendWindow) {
    // SAFETY: the checked loop only writes initialized, tagged immediate integers.
    unsafe {
        let view = &mut *window;
        (&*view.owner).0.with_mut(|words| {
            let data = words.as_mut_ptr();
            let initialized = usize::try_from(view.next.offset_from(data)).unwrap();
            assert!((words.len()..=words.capacity()).contains(&initialized));
            words.set_len(initialized);
        });
    }
}

/// Appends two already-evaluated integers with one capacity check. The compiler
/// selects this only when the first append cannot affect the second operand.
///
/// # Safety
/// Root the exact list and both canonical integer handles throughout the call.
/// Each stored element acquires its own owner, including repeated BigInts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_append_pair(
    list: *const List,
    first: Word,
    second: Word,
) -> i32 {
    // SAFETY: these borrowed words remain rooted even when resizing moves the
    // list's buffer. Acquisition and allocation cannot call user code.
    unsafe {
        let first = Int::borrow(first);
        let second = Int::borrow(second);
        let owner = &*list;
        owner.0.with_mut(|list| {
            if list.capacity() - list.len() < 2 {
                // The first source append can fit even if growing for the second fails.
                return i32::from(
                    try_append_int(list, &first, &owner.0.flags)
                        && try_append_int(list, &second, &owner.0.flags),
                );
            }
            let length = list.len();
            // The capacity check proves that both slots fit. Cloning exact
            // Int owners cannot unwind; publish only after both are initialized.
            let output = list.as_mut_ptr().add(length);
            output.write((*first).clone());
            output.add(1).write((*second).clone());
            list.set_len(length + 2);
            1
        })
    }
}

/// Returns an owned nonzero integer word, or raw zero with a pending error.
///
/// # Safety
/// The caller roots the exact integer returned by a Python length slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_length_result(value: Word) -> Word {
    // SAFETY: this is the nonzero tagged result of the user's __len__ method.
    let n = unsafe { Int::borrow(value) };
    let negative = n
        .as_small()
        .map_or_else(|| n.big().sign() == num_bigint::Sign::Minus, |i| i < 0);
    if negative {
        return Error::new(Kind::ValueError, "__len__() should return >= 0").returning(0);
    }
    if decode_index(&n).is_err() {
        return Error::new(
            Kind::OverflowError,
            "cannot fit 'int' into an index-sized integer",
        )
        .returning(0);
    }
    (*n).clone().into_raw()
}

/// # Safety
/// The argument must be a live list handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_pop(list: *const List) -> Word {
    // SAFETY: the caller roots the list, and removal returns an independent owner.
    let owned = unsafe {
        (&*list).0.with_mut(|list| {
            list.pop()
                .ok_or_else(|| Error::new(Kind::IndexError, "pop from empty list"))
        })
    };
    finish(owned.map(Int::into_raw), 0)
}

/// # Safety
/// The argument must be a live list handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_len(list: *const List) -> Word {
    // SAFETY: the rooted list is accessed only for a nonreentrant length read.
    let length = unsafe { (&*list).0.with(IntWords::len) };
    debug_assert!(length <= MAX_LIST_LEN);
    // The buffer's allocation limit guarantees that this is a small integer.
    ((length as Word) << 1) | 1
}

/// Find the insertion point in an exact integer list without invoking user code.
///
/// # Safety
/// The caller roots the list and the borrowed integer for this nonreentrant read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_bisect_left(list: *const List, needle: Word) -> Word {
    // SAFETY: the caller roots both inputs, and integer comparison cannot mutate this list.
    let needle = unsafe { Int::borrow(needle) };
    // SAFETY: this rooted list is borrowed only while comparing exact integers without callbacks.
    let index = unsafe {
        (&*list)
            .0
            .with(|values| bisect_ints::<true>(values, &needle))
    };
    ((index as Word) << 1) | 1
}

/// Find the insertion point after equal values in an exact integer list.
///
/// # Safety
/// The caller roots the list and the borrowed integer for this nonreentrant read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_bisect_right(list: *const List, needle: Word) -> Word {
    // SAFETY: the caller roots both inputs, and integer comparison cannot mutate this list.
    let needle = unsafe { Int::borrow(needle) };
    // SAFETY: this rooted list is borrowed only while comparing exact integers without callbacks.
    let index = unsafe {
        (&*list)
            .0
            .with(|values| bisect_ints::<false>(values, &needle))
    };
    ((index as Word) << 1) | 1
}

fn bisect_ints<const LEFT: bool>(values: &[Int], needle: &Int) -> usize {
    let mut low = 0;
    let mut high = values.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let comparison = values[mid].cmp(needle);
        if if LEFT {
            comparison.is_lt()
        } else {
            !comparison.is_gt()
        } {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

fn bisect_indices(lo: &Int, hi: &Int) -> Result<(isize, isize)> {
    let lo = signed_index(lo).ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C ssize_t",
        )
    })?;
    let hi = signed_index(hi).ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            "cannot fit 'int' into an index-sized integer",
        )
    })?;
    if lo < 0 {
        return Err(Error::new(Kind::ValueError, "lo must be non-negative"));
    }
    Ok((lo, hi))
}

fn bisect_ints_bounds<const LEFT: bool>(
    values: &[Int],
    needle: &Int,
    lo: isize,
    hi: isize,
    index_error: &'static str,
) -> Result<Word> {
    let hi = if hi == -1 { values.len() as isize } else { hi };
    if lo >= hi {
        return Ok(Int::from_usize(lo as usize).into_raw());
    }
    let mut low = lo as usize;
    let mut high = hi as usize;
    if high <= values.len() {
        let index = low + bisect_ints::<LEFT>(&values[low..high], needle);
        return Ok(((index as Word) << 1) | 1);
    }
    while low < high {
        let mid = low + (high - low) / 2;
        let value = values
            .get(mid)
            .ok_or_else(|| Error::new(Kind::IndexError, index_error))?;
        let comparison = value.cmp(needle);
        if if LEFT {
            comparison.is_lt()
        } else {
            !comparison.is_gt()
        } {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    Ok(Int::from_usize(low).into_raw())
}

fn list_bisect_bounds<const LEFT: bool>(
    list: &List,
    needle: &Int,
    lo: &Int,
    hi: &Int,
) -> Result<Word> {
    let (lo, hi) = bisect_indices(lo, hi)?;
    // SAFETY: exact integer comparisons cannot reenter or mutate this rooted list.
    unsafe {
        list.0.with(|values| {
            bisect_ints_bounds::<LEFT>(values, needle, lo, hi, "list index out of range")
        })
    }
}

/// Search a bounded exact integer list using the left insertion rule.
///
/// # Safety
/// All four ABI operands are rooted for this nonreentrant read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_bisect_left_bounds(
    list: *const List,
    needle: Word,
    lo: Word,
    hi: Word,
) -> Word {
    // SAFETY: the caller roots the list and integer words, and this search does not invoke callbacks.
    let result = unsafe {
        list_bisect_bounds::<true>(
            &*list,
            &Int::borrow(needle),
            &Int::borrow(lo),
            &Int::borrow(hi),
        )
    };
    finish(result, 0)
}

/// Search a bounded exact integer list using the right insertion rule.
///
/// # Safety
/// All four ABI operands are rooted for this nonreentrant read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_bisect_right_bounds(
    list: *const List,
    needle: Word,
    lo: Word,
    hi: Word,
) -> Word {
    // SAFETY: the caller roots the list and integer words, and this search does not invoke callbacks.
    let result = unsafe {
        list_bisect_bounds::<false>(
            &*list,
            &Int::borrow(needle),
            &Int::borrow(lo),
            &Int::borrow(hi),
        )
    };
    finish(result, 0)
}

/// Sums an exact integer list and an already-evaluated starting value.
///
/// An i32 reduction avoids per-element integer owners and arithmetic calls.
/// Other representations retain arbitrary-precision addition. Addition cannot
/// invoke user code, so adding the start after the list subtotal is equivalent
/// and leaves pending exception state unchanged.
///
/// # Safety
/// The caller roots the list and canonical integer start throughout this call.
/// This nonreentrant call never mutates the list or exposes its storage.
/// The result transfers one independently owned canonical integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_sum(list: *const List, start: Word) -> Word {
    // SAFETY: the rooted list is read without callbacks or escaped borrows.
    let subtotal = unsafe { (&*list).0.with(|values| sum_ints(values.iter())) };
    // SAFETY: start remains rooted, and subtotal owns the other integer.
    unsafe { imre_int_binary(start, subtotal.0, 0) }
}

/// Sum borrowed integer limbs directly in the signed-word ABI.
///
/// # Safety
/// The caller roots the exact integer list. No callback can mutate its
/// storage here. Both start and return value are raw bits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_sum_word(list: *const List, start: u64) -> u64 {
    // SAFETY: the caller keeps every input alive until the borrow ends.
    unsafe { (&*list).0.with(|xs| sum_list_words(xs, start)) }
}

fn sum_list_words(xs: &[Int], start: u64) -> u64 {
    // Don't scan the list twice if either endpoint already rules out
    // the common representation. No speculative pointer dereferences.
    if let [first, .., last] = xs
        && first.0 & last.0 & 1 == 1
    {
        // For an odd word, toggling the sign bit before a logical shift
        // yields the integer plus 2^62. Correct the bias once after the
        // reduction. Both the sum and the tag check can vectorize.
        let (sum, tags) = xs.iter().fold((0u64, 1 as Word), |(sum, tags), item| {
            let biased = (item.0 as u64 ^ (1u64 << 63)) >> 1;
            (sum.wrapping_add(biased), tags & item.0)
        });
        if tags != 0 {
            return sum
                .wrapping_sub((xs.len() as u64) << 62)
                .wrapping_add(start);
        }
    }
    sum_words(xs.iter(), start)
}

fn sum_words<'a>(xs: impl Iterator<Item = &'a Int>, start: u64) -> u64 {
    xs.map(prefix_words::low_word)
        .fold(start, u64::wrapping_add)
}

/// Materializes the running totals of a rooted integer list into one output buffer.
///
/// # Safety
/// The list and the optional nonzero canonical integer handle must stay live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_accumulate(list: *const List, initial: Word) -> *const List {
    // SAFETY: a nonzero initial argument borrows the caller's rooted integer.
    let initial = (initial != 0).then(|| unsafe { Int::borrow(initial) });
    // SAFETY: the exact source stays rooted and integer addition cannot invoke Python.
    let values = unsafe {
        (&*list)
            .0
            .with(|items| integer_prefixes(items, initial.as_deref()))
    };
    match values.and_then(|v| ListOwner::try_new(List::new(v)).map_err(|_| Error::allocation())) {
        Ok(list) => ListOwner::into_raw(list),
        Err(error) => error.returning(std::ptr::null()),
    }
}

fn integer_prefixes(items: &[Int], initial: Option<&Int>) -> Result<Vec<Int>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(items.len() + usize::from(initial.is_some()))
        .map_err(|_| Error::allocation())?;
    let mut items = items.iter();
    if let Some(first) = initial.or_else(|| items.next()) {
        values.push(first.clone());
        while let Some(item) = items.next() {
            let previous = values.last().unwrap();
            let total = previous.add(item);
            let consecutive_wide = (previous.0 | total.0) & 1 == 0;
            values.push(total);
            if consecutive_wide {
                prefix_words::extend(&mut values, items.as_slice())?;
                break;
            }
        }
    }
    Ok(values)
}

/// Shares exact reduction between whole lists and normalized slice selections.
/// Cloning the borrowed iterator permits a checked fast pass without acquiring
/// element owners; neither pass can mutate the source or call user code.
fn sum_ints<'a>(values: impl Iterator<Item = &'a Int> + Clone) -> Int {
    let (length, upper) = values.size_hint();
    // Callers use standard slice iterators and adapters. Equal bounds retain
    // the exact-count proof for a chain even though Chain cannot implement
    // ExactSizeIterator generally: its component lengths might overflow usize.
    if upper == Some(length) && length <= i32::MAX as usize {
        // For a tagged i32, (2*x+1)+(2^32-1) is even and fits
        // in 33 bits. Every other encoding sets at least one bit
        // outside that mask. Accumulate tags and test the mask once.
        const VALID: Word = ((1 as Word) << 33) - 2;
        let (encoded, bits) = values
            .clone()
            .fold((0 as Word, 0 as Word), |(sum, bits), value| {
                (
                    sum.wrapping_add(value.0),
                    bits | value.0.wrapping_add(((1 as Word) << 32) - 1),
                )
            });
        if bits & !VALID == 0 {
            // Subtract one tag per element modulo 2^64. Twice the exact
            // sum of up to 2^31-1 signed i32 values fits in signed i64.
            let twice = encoded.wrapping_sub(length as Word) as i64;
            return Int::small(twice >> 1).unwrap();
        }
    }
    if values.clone().any(Int::is_prefix)
        && let Some(sum) = prefix_words::sum(values.clone())
    {
        return sum;
    }
    values.fold(Int::small(0).unwrap(), |sum, value| {
        // SAFETY: both owned/borrowed canonical integers remain live for addition.
        Int(unsafe { imre_int_binary(sum.0, value.0, 0) })
    })
}

/// Counts a nonempty range only when its captured components are tagged small.
///
/// # Safety
/// All arguments must be rooted canonical integer handles.
unsafe fn small_range_trips(start: Word, stop: Word, step: Word) -> Option<usize> {
    // SAFETY: the components remain rooted during these nonreentrant reads.
    let (start, stop, step) = unsafe {
        (
            Int::borrow(start).as_small()?,
            Int::borrow(stop).as_small()?,
            Int::borrow(step).as_small()?,
        )
    };
    // Differences of tagged-small values and a negated small step fit i64.
    if step > 0 && stop > start {
        Some(usize::try_from((stop - start - 1) / step + 1).unwrap_or(usize::MAX))
    } else if step < 0 && start > stop {
        Some(usize::try_from((start - stop - 1) / -step + 1).unwrap_or(usize::MAX))
    } else {
        None
    }
}

/// Gives one empty output list a best-effort capacity hint, capped at 256 KiB.
/// A break, error, or untaken branch may consume fewer slots than estimated.
/// Allocation failure is ignored; the ordinary append retains its error behavior.
///
/// # Safety
/// `list` is a rooted list or null; the range arguments are rooted canonical
/// integers. `per_iteration` is a decoded native count, not a tagged integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_reserve_range(
    list: *const List,
    start: Word,
    stop: Word,
    step: Word,
    per_iteration: Word,
) {
    let per_iteration = usize_of(per_iteration);
    if list.is_null() {
        return;
    }
    // SAFETY: all range components remain rooted throughout the estimate.
    let Some(trips) = (unsafe { small_range_trips(start, stop, step) }) else {
        return;
    };
    let capacity = trips
        .saturating_mul(per_iteration)
        .min(MAX_REUSED_LIST_CAPACITY);
    // SAFETY: the caller roots the list for this nonreentrant reservation.
    let list = unsafe { &*list };
    let displaced = RANGE_HINT_SLOTS.try_with(|used| {
        let other_slots = used.get() - (list.0.flags.get() & HINT_SLOTS);
        let available = MAX_LIVE_RANGE_HINT_SLOTS - other_slots;
        if capacity > available {
            return Vec::new();
        }
        // SAFETY: no buffer address or storage borrow escapes, and the
        // reservation leaves existing elements untouched.
        unsafe {
            list.0.with_mut(|values| {
                if !values.is_empty()
                    || values.capacity() >= capacity
                    || list.0.flags.get() & SORTING_EMPTY != 0
                {
                    return Vec::new();
                }
                let mut buffer = take_list_buffer(capacity);
                if buffer.capacity() < capacity && buffer.try_reserve_exact(capacity).is_err() {
                    return buffer;
                }
                let slots = buffer.capacity();
                if slots > available {
                    return buffer;
                }
                list.0.flags.set(slots);
                used.set(other_slots + slots);
                std::mem::replace(values, IntWords::from_vec(buffer)).into_vec()
            })
        }
    });
    drop(displaced);
}

/// Check the tag and i32 range with a single vectorizable reduction.
#[inline(always)]
fn all_tagged_i32(values: &[Int]) -> bool {
    // Subtract the tagged i32 minimum from each word. Valid words become
    // even offsets in 0..=2*u32::MAX; boxed handles give odd offsets.
    let bias = u32::MAX as Word;
    let bits = values
        .iter()
        .fold(0, |bits, value| bits | value.0.wrapping_add(bias));
    bits & !(bias << 1) == 0
}

/// Scan four tagged words per vector when AVX2 is available.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn all_tagged_i32_avx2(values: &[Int]) -> bool {
    all_tagged_i32(values)
}

/// Guards native arithmetic in a loop that cannot replace this list's elements.
/// The caller keeps the list rooted and excludes mutation until the guarded
/// reads finish; arbitrary-precision values select the original checked loop.
/// Scanning is worthwhile only when the list has at most four elements per
/// planned iteration. Empty, zero-step, and arbitrary-precision ranges decline
/// specialization without reporting an error or scanning any list elements.
///
/// # Safety
/// `list` must be a rooted list handle or a null uninitialized local, accessed
/// on its owning thread. Null selects the original loop without dereferencing it.
/// The remaining arguments are rooted canonical integer range components.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_all_i32(
    list: *const List,
    start: Word,
    stop: Word,
    step: Word,
) -> u32 {
    if list.is_null() {
        return 0;
    }
    // SAFETY: all range components remain rooted throughout the estimate.
    let Some(trips) = (unsafe { small_range_trips(start, stop, step) }) else {
        return 0;
    };
    // SAFETY: the handle is rooted and the null case returned above.
    let storage = unsafe { &(*list).0 };
    if storage.flags.get() & ALL_I32_LIST_VALUES != 0 {
        return 1;
    }
    // SAFETY: this read cannot reenter or retain a storage reference.
    let valid = unsafe {
        storage.with(|values| {
            if values.len().div_ceil(4) > trips {
                return false;
            }
            #[cfg(target_arch = "x86_64")]
            if values.len() >= 32 && std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the runtime feature check permits AVX2 in this function.
                return all_tagged_i32_avx2(values);
            }
            all_tagged_i32(values)
        })
    };
    if valid {
        storage.flags.set(storage.flags.get() | ALL_I32_LIST_VALUES);
    }
    u32::from(valid)
}

/// # Safety
/// The arguments must be live list and integer handles. Returns a new list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_repeat(list: *const List, count: Word) -> *const List {
    // SAFETY: the caller roots the count; integer conversion cannot reenter.
    let count = unsafe { Int::borrow(count) };
    let Some(count) = signed_index(&count) else {
        return Error::new(
            Kind::OverflowError,
            "cannot fit 'int' into an index-sized integer",
        )
        .returning(std::ptr::null());
    };
    if count <= 0 {
        return imre_list_new();
    }
    let count = count as usize;
    // SAFETY: cloning creates owned elements without reentry; only the new
    // vector escapes, and no references into the source buffer are retained.
    let result = unsafe {
        (&*list).0.with(|list| {
            let length = list
                .len()
                .checked_mul(count)
                .filter(|&length| length <= isize::MAX as usize / size_of::<Int>())
                .ok_or_else(Error::memory_error)?;
            let mut result = Vec::new();
            result
                .try_reserve_exact(length)
                .map_err(|_| Error::allocation())?;
            if let [item] = list.as_slice()
                && item.as_small().is_some()
            {
                // Immediate words own no references; the reserved buffer can
                // be filled in one pass without cloning or growing per item.
                result.resize_with(length, || Int(item.0));
            } else if !list.is_empty() {
                for _ in 0..count {
                    result.extend(list.iter().cloned());
                }
            }
            Ok(result)
        })
    };
    finish(result.map(new_list), std::ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_range_step_zero() {
    Error::new(Kind::ValueError, "range() arg 3 must not be zero").raise();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn integer_bisect_preserves_python_midpoints_for_unsorted_inputs() {
        let values: Vec<_> = [0, 0, 0, 1, 0]
            .into_iter()
            .map(|n| Int::small(n).unwrap())
            .collect();
        assert_eq!(bisect_ints::<true>(&values, &Int::small(1).unwrap()), 5);
        assert_eq!(bisect_ints::<false>(&values, &Int::small(0).unwrap()), 5);
    }

    #[test]
    fn cached_decimal_fields_preserve_whitespace_split_and_integer_values() {
        for width in 1..=10 {
            for padding in 0..32 {
                let digits = "0123456789"[..width].to_owned();
                for separator in [" ", "  ", "\n", "\t", "\u{1c}", "\u{2003}"] {
                    let text = format!(
                        "{}{}{}{}{}{}{}",
                        "a".repeat(padding),
                        separator,
                        digits,
                        separator,
                        "+12",
                        separator,
                        "9x"
                    );
                    for mask in [1, 3, 6, 14, 31] {
                        let mut slots = [Word::MAX; 8];
                        // SAFETY: eight slots cover all selected fields.
                        unsafe { prepare_int_fields(text.as_bytes(), slots.as_mut_ptr(), mask) };
                        let fields: Vec<_> = text
                            .split(|c: char| {
                                c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
                            })
                            .filter(|v| !v.is_empty())
                            .collect();
                        for (index, &word) in slots[..(32 - mask.leading_zeros()) as usize]
                            .iter()
                            .enumerate()
                        {
                            let expected = fields.get(index).and_then(|s| s.parse::<i64>().ok());
                            if word != 0 {
                                assert_ne!(mask & (1 << index), 0);
                                // SAFETY: each nonzero slot holds a live integer written by the parser.
                                let value = unsafe { Int::borrow(word) }.as_small();
                                assert_eq!(value, expected, "{text:?} {index}");
                            } else if mask & (1 << index) != 0
                                && width <= 8
                                && fields.get(index) == Some(&digits.as_str())
                                && separator == " "
                            {
                                assert!(word != 0, "missing short decimal in {text:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    use objects::exceptions::{
        imre_error_pending, imre_error_take, imre_exception_matches, imre_exception_message,
    };

    #[test]
    fn output_works_with_and_without_a_reserved_buffer() {
        for capacity in [0, 8] {
            let mut output = BinaryOutput::with_buffer(Vec::with_capacity(capacity), Vec::new());
            output.write_all(b"abc").unwrap();
            assert_eq!(output.inner.is_empty(), capacity != 0);
            output.write_all(b"0123456789").unwrap();
            output.write_all(b"z").unwrap();
            output.flush().unwrap();
            assert_eq!(output.inner, b"abc0123456789z");
        }
    }

    #[test]
    fn nested_capture_leaves_pending_standard_output_untouched() {
        let mut output = Output::with_stream(Vec::new(), 16, false);
        output.write_all(b"before ").unwrap();
        output.captures.push(Vec::new());
        output.write_all(b"outer ").unwrap();
        output.captures.push(Vec::new());
        assert_eq!(output.write(b"inner").unwrap(), 5);
        output.flush().unwrap();
        assert!(output.raw.inner.is_empty());
        assert_eq!(output.captures.pop().unwrap(), b"inner");
        output.write_all(b"example").unwrap();
        assert_eq!(output.captures.pop().unwrap(), b"outer example");
        output.write_all(b"after").unwrap();
        output.flush().unwrap();
        assert_eq!(output.raw.inner, b"before after");
    }

    #[test]
    fn output_retries_only_the_unwritten_suffix() {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            failed: bool,
        }
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.bytes.is_empty() {
                    return self.bytes.write(&bytes[..bytes.len().min(2)]);
                }
                if !self.failed {
                    self.failed = true;
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                self.bytes.write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut output = BinaryOutput::with_buffer(Vec::with_capacity(16), Sink::default());
        output.write_all(b"partial").unwrap();
        assert_eq!(
            output.flush().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        output.flush().unwrap();
        assert_eq!(output.inner.bytes, b"partial");
    }

    #[test]
    fn nonblocking_output_keeps_the_suffix_that_fits() {
        struct Pipe<'a>(&'a mut [u8]);

        impl Write for Pipe<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.0.is_empty() && !bytes.is_empty() {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                self.0.write(bytes)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        for (prefix, next, fits) in [
            ("", "abcdef", true),
            ("abc", "def", true),
            ("", "abcdefg", false),
            ("abc", "defg", false),
        ] {
            let mut pipe = [0; 2];
            let mut restored = [0; 4];
            let mut output = BinaryOutput::with_buffer(Vec::with_capacity(4), Pipe(&mut pipe));
            output.write_all(prefix.as_bytes()).unwrap();
            let result = output.write_all(next.as_bytes()).map_err(|e| e.kind());
            assert_eq!(
                result,
                if fits {
                    Ok(())
                } else {
                    Err(io::ErrorKind::WouldBlock)
                }
            );
            output.inner = Pipe(&mut restored);
            output.flush().unwrap();
            assert_eq!(&pipe, b"ab");
            assert_eq!(&restored, b"cdef");
        }
    }

    #[test]
    fn paired_append_preserves_order_and_independent_bigint_owners() {
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&big);
        let big_word = Shared::as_ptr(&big) as Word;
        let negative = Int::small(-7).unwrap().0;
        let values = vec![Int::small(9).unwrap()];
        let list = ListOwner::new(List::new(values));
        // SAFETY: both inputs and the exact list remain rooted. The second call
        // borrows its repeated input from the list itself across buffer growth.
        unsafe {
            assert_eq!(
                imre_list_append_pair(ListOwner::as_ptr(&list), big_word, negative),
                1
            );
            assert_eq!(Shared::strong_count(&big), 2);
            let borrowed = list.0.with(|values| values[1].0);
            assert_eq!(
                imre_list_append_pair(ListOwner::as_ptr(&list), borrowed, borrowed),
                1
            );
            assert_eq!(Shared::strong_count(&big), 4);
            list.0.with(|values| {
                assert_eq!(values.len(), 5);
                assert_eq!(values[0].as_small(), Some(9));
                assert_eq!(values[1].0, big_word);
                assert_eq!(values[2].as_small(), Some(-7));
                assert_eq!(values[3].0, big_word);
                assert_eq!(values[4].0, big_word);
            });
        }
        drop(big);
        assert_eq!(weak.strong_count(), 3);
        drop(list);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn word_sums_preserve_every_sign_bit_and_reject_non_immediate_lanes() {
        let mut values = Vec::new();
        let mut expected = u64::MAX;
        for i in 0..65 {
            let n = [MIN_SMALL, MAX_SMALL, MAX_SMALL, -1, 0][i % 5];
            expected = expected.wrapping_add(n as u64);
            values.push(Int::small(n).unwrap());
            assert_eq!(sum_list_words(&values, u64::MAX), expected);
        }
        for i in 0..values.len() {
            for n in [i64::MIN, MAX_SMALL + 1, i64::MAX] {
                let mut mixed = values.clone();
                let old = mixed[i].as_small().unwrap();
                mixed[i] = Int::new(n.into());
                assert_eq!(
                    sum_list_words(&mixed, u64::MAX),
                    expected.wrapping_sub(old as u64).wrapping_add(n as u64),
                );
            }
        }
    }

    #[test]
    fn list_sum_reduces_signed_i32_values_across_vector_boundaries() {
        let pattern = [i32::MIN, i32::MAX, -1, 0, 1];
        for length in [0, 1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33, 257] {
            let expected = (0..length)
                .map(|index| BigInt::from(pattern[index % pattern.len()]))
                .sum::<BigInt>();
            let list = List::new(
                (0..length)
                    .map(|index| Int::small(i64::from(pattern[index % pattern.len()])).unwrap())
                    .collect(),
            );
            for start in [0, -19, MIN_SMALL, MAX_SMALL] {
                let start = Int::small(start).unwrap();
                // SAFETY: both exact arguments remain rooted for the sum.
                let result = Int(unsafe { imre_list_sum(&list, start.0) });
                assert_eq!(result.big().as_ref(), &(&expected + start.big().as_ref()));
            }
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_sum_preserves_large_values_cancellation_and_canonical_results() {
        let huge = BigInt::from(1) << 140_u32;
        for (values, start) in [
            (vec![], huge.clone()),
            (vec![-huge.clone(), 17.into()], huge.clone()),
            (vec![huge.clone(), 17.into()], -huge.clone()),
            (vec![huge.clone(), -huge.clone(), 5.into()], 9.into()),
            (
                vec![BigInt::from(i32::MIN) - 1, BigInt::from(i32::MAX) + 1],
                0.into(),
            ),
            (
                vec![MAX_SMALL.into(), MAX_SMALL.into(), MIN_SMALL.into()],
                0.into(),
            ),
        ] {
            let expected = values.iter().sum::<BigInt>() + &start;
            let list = List::new(values.into_iter().map(Int::new).collect());
            let start = Int::new(start);
            // SAFETY: both exact arguments remain rooted for the sum.
            let result = Int(unsafe { imre_list_sum(&list, start.0) });
            assert_eq!(result.big().as_ref(), &expected);
            assert_eq!(
                result.as_small(),
                expected
                    .to_i64()
                    .filter(|value| (MIN_SMALL..=MAX_SMALL).contains(value))
            );
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_sum_borrows_aliased_inputs_and_owns_results_after_mutation() {
        let positive = crate::wide_owner(BigInt::from(1) << 120_u32);
        let negative = wide_owner(-&positive.0);
        let positive_weak = Shared::downgrade(&positive);
        let negative_weak = Shared::downgrade(&negative);
        let list = ListOwner::new(List::new(vec![
            Int(Shared::into_raw(positive.clone()) as Word),
            Int(Shared::into_raw(negative.clone()) as Word),
            Int::small(7).unwrap(),
        ]));
        let alias = list.clone();
        let start = Shared::as_ptr(&positive) as Word;
        // SAFETY: start is rooted both directly and by the list. The aliased
        // mutation occurs between reductions, after all storage borrows end.
        let result = unsafe {
            let result = Int(imre_list_sum(ListOwner::as_ptr(&list), start));
            assert_eq!(result.big().as_ref(), &(&positive.0 + 7));
            assert_eq!(Shared::strong_count(&positive), 2);
            assert_eq!(Shared::strong_count(&negative), 2);
            assert_eq!(
                imre_list_set_index(ListOwner::as_ptr(&alias), 0, Int::small(42).unwrap().0),
                1
            );
            let changed = Int(imre_list_sum(ListOwner::as_ptr(&list), start));
            assert_eq!(changed.as_small(), Some(49));
            result
        };
        drop(alias);
        drop(list);
        assert_eq!(Shared::strong_count(&positive), 1);
        assert_eq!(Shared::strong_count(&negative), 1);
        let expected = &positive.0 + 7;
        drop(positive);
        drop(negative);
        assert!(positive_weak.upgrade().is_none());
        assert!(negative_weak.upgrade().is_none());
        assert_eq!(result.big().as_ref(), &expected);
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_header_reuse_preserves_strong_and_weak_aliases() {
        std::thread::spawn(|| {
            // SAFETY: every raw owner is consumed exactly once; the extra
            // retained owner keeps the original list live across the first release.
            unsafe {
                let original = imre_list_new();
                assert_eq!(original.addr() & 15, 0);
                imre_list_retain(original);
                imre_list_release(original);
                assert!(LIST_HEADERS.with(|headers| headers.borrow().iter().all(Option::is_none)));
                imre_list_append(original, Int::small(7).unwrap().0);
                let distinct = imre_list_new();
                assert_ne!(distinct, original);
                imre_list_release(distinct);
                imre_list_release(original);
                let reused = imre_list_new();
                assert_eq!(reused, original);
                assert_eq!(Int(imre_list_len(reused)).as_small(), Some(0));
                let owner = ListOwner::from_raw(reused);
                let weak = ListOwner::downgrade(&owner);
                imre_list_release(ListOwner::into_raw(owner));
                assert!(weak.upgrade().is_none());
                let next = imre_list_new();
                assert_ne!(next, weak.as_ptr());
                imre_list_release(next);
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn list_header_reuse_releases_elements_and_keeps_buffers_separate() {
        std::thread::spawn(|| {
            let big = crate::wide_owner(BigInt::from(1_u8) << 200_u32);
            let weak = Shared::downgrade(&big);
            let integer = Int(Shared::into_raw(big) as Word);
            let list = new_list(vec![integer.clone(), integer]);
            // SAFETY: the sequence retains the list, then releases its last
            // owner through WordKind. Reuse must retain neither BigInt owner.
            unsafe {
                let parent = objects::imre_seq_new(4);
                objects::imre_seq_append(parent, list as Word, 4);
                imre_list_release(list);
                assert_eq!(weak.strong_count(), 2);
                objects::imre_object_release(parent);
                assert!(weak.upgrade().is_none());
                let reused = imre_list_new();
                assert_eq!(reused, list);
                imre_list_release(reused);
            }
            let mut values = Vec::with_capacity(16);
            values.push(Int::small(9).unwrap());
            let buffer = values.as_ptr();
            // SAFETY: the constructor transfers its sole owner to release.
            unsafe { imre_list_release(new_list(values)) };
            LIST_HEADERS.with(|headers| {
                for header in headers.borrow().iter().flatten() {
                    // SAFETY: cached headers cannot be accessed by the language
                    // and this read does not mutate or reenter their storage.
                    unsafe {
                        header.0.with(|values| {
                            assert!(values.is_empty());
                            assert!(!values.spilled());
                        });
                    }
                }
            });
            let reused = take_list_buffer(16);
            assert_eq!(reused.as_ptr(), buffer);
            assert!(reused.is_empty());
            assert_eq!(imre_error_pending(), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn list_header_cache_is_bounded_and_declines_reentry() {
        std::thread::spawn(|| {
            let lists = [imre_list_new(), imre_list_new(), imre_list_new()];
            // SAFETY: these distinct, unaliased owners are consumed once.
            unsafe {
                for list in lists {
                    imre_list_release(list);
                }
            }
            LIST_HEADERS.with(|headers| {
                let borrowed = headers.borrow_mut();
                let pointers = || {
                    borrowed
                        .each_ref()
                        .map(|owner| owner.as_ref().map(ListOwner::as_ptr))
                };
                assert_eq!(pointers(), [Some(lists[1]), Some(lists[0])]);
                let fresh = imre_list_new();
                assert!(!pointers().contains(&Some(fresh)));
                // SAFETY: failed cache borrowing falls back to consuming this
                // new owner normally, without disturbing the borrowed slots.
                unsafe { imre_list_release(fresh) };
                assert_eq!(pointers(), [Some(lists[1]), Some(lists[0])]);
            });
        })
        .join()
        .unwrap();
    }

    #[test]
    fn list_header_cache_allows_release_after_thread_local_teardown() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Teardown(Arc<AtomicBool>);
        impl Drop for Teardown {
            fn drop(&mut self) {
                let big = crate::wide_owner(BigInt::from(1_u8) << 200_u32);
                let weak = Shared::downgrade(&big);
                let list = new_list(vec![Int(Shared::into_raw(big) as Word)]);
                // SAFETY: this sole owner must be released even after cache TLS
                // destruction, including the contained BigInt allocation.
                unsafe { imre_list_release(list) };
                assert!(weak.upgrade().is_none());
                self.0.store(true, Ordering::Relaxed);
            }
        }
        thread_local! {
            static TEARDOWN: RefCell<Option<Teardown>> = const { RefCell::new(None) };
        }
        let completed = Arc::new(AtomicBool::new(false));
        let observed = completed.clone();
        std::thread::spawn(move || {
            // Reverse TLS destruction drops the cache before this probe.
            TEARDOWN.with(|probe| *probe.borrow_mut() = Some(Teardown(observed)));
            // SAFETY: this cache warm-up transfers one newly constructed owner.
            unsafe { imre_list_release(imre_list_new()) };
        })
        .join()
        .unwrap();
        assert!(completed.load(Ordering::Relaxed));
    }

    #[test]
    fn list_buffer_reuse_preserves_live_lists_and_uses_a_tight_fit() {
        let mut values = Vec::with_capacity(64);
        values.extend((0..64).map(|value| Int::small(value).unwrap()));
        let allocation = values.as_ptr();
        let list = ListOwner::new(List::new(values));
        let alias = list.clone();
        drop(list);
        assert_eq!(take_list_buffer(48).capacity(), 0);
        drop(alias);
        let mut reused = take_list_buffer(48);
        assert_eq!(reused.as_ptr(), allocation);
        assert_eq!(reused.capacity(), 64);
        assert!(reused.is_empty());
        reused.push(Int::small(-7).unwrap());
        assert_eq!(reused[0].as_small(), Some(-7));
    }

    #[test]
    fn growing_a_list_reuses_storage_and_moves_its_bigint_owners() {
        let bigint = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&bigint);
        let mut values = Vec::with_capacity(8);
        values.push(Int(Shared::into_raw(bigint) as Word));
        values.extend((1..8).map(|i| Int::small(i).unwrap()));
        let original = values.as_ptr();
        let mut spare = Vec::with_capacity(16);
        let allocation = spare.as_ptr();
        recycle_list_buffer(&mut spare);

        let mut values = IntWords::from_vec(values);
        assert!(try_append_int(
            &mut values,
            &Int::small(8).unwrap(),
            &Cell::new(0)
        ));
        assert_eq!(values.as_ptr(), allocation);
        assert_eq!(weak.strong_count(), 1);
        assert_eq!(values[0].big().as_ref(), &BigInt::from(1_u128 << 100));
        assert!(
            values[1..]
                .iter()
                .zip(1..=8)
                .all(|(v, i)| v.as_small() == Some(i))
        );
        assert_eq!(values.len(), 9);
        let displaced = take_list_buffer(8);
        assert!(displaced.is_empty());
        assert_eq!(displaced.as_ptr(), original);
        drop(values);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn first_spill_needs_space_for_the_new_element() {
        recycle_list_buffer(&mut Vec::with_capacity(INLINE_INTS * 2));
        recycle_list_buffer(&mut Vec::with_capacity(INLINE_INTS));
        let hint = Cell::new(0);
        let mut values = IntWords::new();
        for i in 0..=INLINE_INTS {
            assert!(try_append_int(
                &mut values,
                &Int::small(i as i64).unwrap(),
                &hint
            ));
        }
        assert_eq!(values.capacity(), INLINE_INTS * 2);
        assert_eq!(take_list_buffer(INLINE_INTS).capacity(), INLINE_INTS);
        assert_eq!(hint.get(), 0);
    }

    #[test]
    fn first_spills_share_the_live_buffer_budget_with_range_hints() {
        let cached = || {
            let mut buffer = Vec::with_capacity(MAX_REUSED_LIST_CAPACITY);
            recycle_list_buffer(&mut buffer);
        };
        let first = imre_list_new();
        let second = imre_list_new();
        let third = imre_list_new();
        let zero = Int::small(0).unwrap();
        let stop = Int::small(MAX_SMALL).unwrap();
        let one = Int::small(1).unwrap();
        // SAFETY: each list stays rooted through its reservation, append and capacity check.
        unsafe {
            imre_list_reserve_range(first, zero.0, stop.0, one.0, 1);
            cached();
            for _ in 0..=INLINE_INTS {
                assert_eq!(imre_list_append(second, one.0), 1);
            }
            assert_eq!(
                (&*second).0.with(IntWords::capacity),
                MAX_REUSED_LIST_CAPACITY
            );
            assert_eq!(RANGE_HINT_SLOTS.with(Cell::get), MAX_LIVE_RANGE_HINT_SLOTS);
            cached();
            for _ in 0..=INLINE_INTS {
                assert_eq!(imre_list_append(third, one.0), 1);
            }
            assert!((&*third).0.with(IntWords::capacity) <= 8);
            imre_list_release(first);
            let fourth = imre_list_new();
            for _ in 0..=INLINE_INTS {
                assert_eq!(imre_list_append(fourth, one.0), 1);
            }
            assert_eq!(
                (&*fourth).0.with(IntWords::capacity),
                MAX_REUSED_LIST_CAPACITY
            );
            imre_list_release(fourth);
            imre_list_release(second);
            imre_list_release(third);
        }
        assert_eq!(RANGE_HINT_SLOTS.with(Cell::get), 0);
    }

    #[test]
    fn list_buffer_pool_is_bounded_and_declines_reentrant_access() {
        fn cache(capacity: usize) {
            let mut values = Vec::with_capacity(capacity);
            recycle_list_buffer(&mut values);
        }
        fn capacities() -> [usize; 2] {
            LIST_BUFFERS.with(|buffers| buffers.borrow().each_ref().map(Vec::capacity))
        }
        cache(16);
        cache(8);
        let mut smallest = take_list_buffer(8);
        assert_eq!(smallest.capacity(), 8);
        recycle_list_buffer(&mut smallest);
        assert_eq!(take_list_buffer(9).capacity(), 16);
        assert_eq!(take_list_buffer(3).capacity(), 0);
        assert_eq!(take_list_buffer(0).capacity(), 0);
        assert_eq!(take_list_buffer(MAX_REUSED_LIST_CAPACITY + 1).capacity(), 0);
        cache(32);
        cache(64);
        assert_eq!(capacities(), [64, 32]);
        cache(0);
        cache(MAX_REUSED_LIST_CAPACITY + 1);
        assert_eq!(capacities(), [64, 32]);
        cache(MAX_REUSED_LIST_CAPACITY);
        cache(MAX_REUSED_LIST_CAPACITY);
        assert_eq!(capacities(), [MAX_REUSED_LIST_CAPACITY; 2]);
        LIST_BUFFERS.with(|buffers| {
            let borrowed = buffers.borrow_mut();
            assert_eq!(take_list_buffer(MAX_REUSED_LIST_CAPACITY).capacity(), 0);
            let mut values = Vec::with_capacity(8);
            recycle_list_buffer(&mut values);
            assert_eq!(values.capacity(), 0);
            assert_eq!(
                borrowed.each_ref().map(Vec::capacity),
                [MAX_REUSED_LIST_CAPACITY; 2]
            );
        });
    }

    #[test]
    fn list_buffer_pool_releases_bigints_and_survives_thread_teardown() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let bigint = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&bigint);
        let mut values = Vec::with_capacity(8);
        values.push(Int(Shared::into_raw(bigint) as Word));
        recycle_list_buffer(&mut values);
        assert_eq!(values.len(), 1);
        assert_eq!(weak.strong_count(), 1);
        drop(List::new(values));
        assert!(weak.upgrade().is_none());
        LIST_BUFFERS.with(|buffers| {
            assert!(buffers.borrow().iter().all(|buffer| buffer.capacity() == 0));
        });

        struct Teardown(Arc<AtomicBool>);
        impl Drop for Teardown {
            fn drop(&mut self) {
                let mut values = take_list_buffer(8);
                values.try_reserve_exact(8).unwrap();
                values.push(Int::small(1).unwrap());
                drop(List::new(values));
                self.0.store(true, Ordering::Relaxed);
            }
        }
        thread_local! {
            static TEARDOWN: RefCell<Option<Teardown>> = const { RefCell::new(None) };
        }
        let completed = Arc::new(AtomicBool::new(false));
        let observed = completed.clone();
        std::thread::spawn(move || {
            // Initialize the probe first so reverse TLS teardown exercises list
            // cleanup after the buffer cache has already been destroyed.
            TEARDOWN.with(|probe| *probe.borrow_mut() = Some(Teardown(observed)));
            let mut values = Vec::with_capacity(8);
            values.push(Int::small(2).unwrap());
            drop(List::new(values));
        })
        .join()
        .unwrap();
        assert!(completed.load(Ordering::Relaxed));
    }

    #[test]
    fn list_drop_preserves_bigint_owners_at_vector_boundaries() {
        for position in [0, 1, 7, 8, 15, 16, 32] {
            let bigint = crate::wide_owner(BigInt::from(1_u128 << 100));
            let weak = Shared::downgrade(&bigint);
            let mut values = (0..33)
                .map(|value| Int::small(value - 16).unwrap())
                .collect::<Vec<_>>();
            values[position] = Int(Shared::into_raw(bigint) as Word);
            let list = ListOwner::new(List::new(values));
            let alias = list.clone();
            drop(list);
            assert_eq!(weak.strong_count(), 1);
            drop(alias);
            assert!(weak.upgrade().is_none());
        }
        for length in [0, 1, 7, 8, 15, 16, 33] {
            let values = [MIN_SMALL, 0, MAX_SMALL]
                .into_iter()
                .cycle()
                .take(length)
                .map(|value| Int::small(value).unwrap())
                .collect();
            drop(List::new(values));
        }
    }

    #[test]
    fn list_repeat_checks_the_multiplier_before_the_allocation() {
        let empty = List::new(Vec::new());
        let elements = List::new(vec![Int::from(3), Int::from(7)]);
        let beyond_index = BigInt::from(1) << 160usize;
        for count in [beyond_index.clone(), -beyond_index] {
            let count = Int::new(count);
            // SAFETY: both operands are live. Taking the error transfers its owner.
            unsafe {
                assert!(imre_list_repeat(&empty, count.0).is_null());
                let error = imre_error_take();
                assert!(!error.is_null());
                assert_eq!(imre_exception_matches(error, Kind::OverflowError as u32), 1);
                let message = StrOwner::from_raw(imre_exception_message(error));
                assert_eq!(
                    message.as_str(),
                    "cannot fit 'int' into an index-sized integer"
                );
                objects::imre_object_release(error);
            }
        }
        let count = Int::from(1i64 << 60);
        // SAFETY: the empty list produces an owned empty result; the nonempty
        // list would need more than isize::MAX bytes and never allocates it.
        unsafe {
            let result = imre_list_repeat(&empty, count.0);
            assert!(!result.is_null());
            assert_eq!(imre_list_len(result), Int::from(0).0);
            imre_list_release(result);
            assert!(imre_list_repeat(&elements, count.0).is_null());
            let error = imre_error_take();
            assert!(!error.is_null());
            assert_eq!(imre_exception_matches(error, Kind::MemoryError as u32), 1);
            let message = StrOwner::from_raw(imre_exception_message(error));
            assert!(message.is_empty());
            objects::imre_object_release(error);
        }
    }

    #[test]
    fn scalar_strings_preserve_integer_boundaries_and_python_spellings() {
        for value in [
            BigInt::from(MIN_SMALL),
            BigInt::from(MAX_SMALL),
            BigInt::from(0),
            BigInt::from(1_u128 << 100),
            -BigInt::from(1_u128 << 100),
        ] {
            let expected = value.to_string();
            let value = Int::new(value);
            // SAFETY: the integer stays rooted and the returned string transfers ownership.
            let formatted = unsafe { StrOwner::from_raw(imre_int_str(value.0)) };
            drop(value);
            assert_eq!(formatted.as_str(), expected);
        }
        // SAFETY: each conversion returns one fresh owned string handle.
        unsafe {
            assert_eq!(StrOwner::from_raw(imre_bool_str(0)).as_str(), "False");
            assert_eq!(StrOwner::from_raw(imre_bool_str(1)).as_str(), "True");
            assert_eq!(StrOwner::from_raw(imre_none_str()).as_str(), "None");
        }
    }

    fn clear_index_error() {
        assert_eq!(imre_error_pending(), 1);
        let error = imre_error_take();
        assert!(!error.is_null());
        // SAFETY: take transfers one owned exception; inspect and release it once.
        unsafe {
            assert_eq!(imre_exception_matches(error, Kind::IndexError as u32), 1);
            objects::imre_object_release(error);
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn decimal_input_checks_digits_after_validating_the_literal() {
        let limit = 640;
        for text in [
            "0".repeat(641),
            "１".repeat(641),
            format!("+1{}", "_1".repeat(640)),
        ] {
            assert!(parse_decimal_int_with_limit(&text, limit).is_err());
            assert!(matches!(
                parse_decimal_int_with_limit(&text, 0),
                Ok(Some(_))
            ));
        }
        let exact = format!(" -٠{} ", "_０".repeat(639));
        let value = parse_decimal_int_with_limit(&exact, limit).ok().flatten();
        assert_eq!(value.and_then(|value| value.as_small()), Some(0));
        let embedded_nul = format!("{}\0suffix", "0".repeat(641));
        assert!(parse_decimal_int_with_limit(&embedded_nul, limit).is_err());
        assert!(matches!(
            parse_decimal_int_with_limit(&embedded_nul, 0),
            Ok(None)
        ));
        let invalid = format!("{}_", "0".repeat(641));
        assert!(matches!(
            parse_decimal_int_with_limit(&invalid, limit),
            Ok(None)
        ));
    }

    #[test]
    fn decimal_input_preserves_signs_separators_and_tag_boundaries() {
        for (source, expected, small) in [
            ("\u{2003}+00017\t", "17", true),
            ("\u{2003}-١_２_𝟛\u{85}", "-123", true),
            (
                "+١٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠٠",
                "1000000000000000000000000000000",
                false,
            ),
            ("-0", "0", true),
            ("-4_611_686_018_427_387_904", "-4611686018427387904", true),
            ("4611686018427387903", "4611686018427387903", true),
            ("-4611686018427387904", "-4611686018427387904", true),
            ("4611686018427387904", "4611686018427387904", false),
            ("-4611686018427387905", "-4611686018427387905", false),
            ("9223372036854775807", "9223372036854775807", false),
            ("-9223372036854775808", "-9223372036854775808", false),
            ("9223372036854775808", "9223372036854775808", false),
            ("-9223372036854775809", "-9223372036854775809", false),
            (
                "+100_000_000_000_000_000_000_000_000_000_000",
                "100000000000000000000000000000000",
                false,
            ),
        ] {
            let source = Str::new(source);
            // SAFETY: source remains alive throughout the call; Int owns its result.
            let parsed = Int(unsafe { imre_int_parse(&source) });
            assert_eq!(parsed.big().to_string(), expected);
            assert_eq!(parsed.as_small().is_some(), small);
        }
    }

    #[test]
    fn decimal_input_accepts_decimal_digit_blocks_without_numeric_lookalikes() {
        for start in [0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0xff10, 0x1d7ce, 0x1d7d8] {
            for digit in 0..10 {
                let source = Str::from(char::from_u32(start + digit).unwrap().to_string());
                // SAFETY: source stays rooted; the returned integer is owned.
                let parsed = Int(unsafe { imre_int_parse(&source) });
                assert_eq!(imre_error_pending(), 0);
                assert_eq!(parsed.as_small(), Some(i64::from(digit)));
            }
        }
    }

    #[test]
    fn decimal_input_errors_preserve_python_repr_and_original_whitespace() {
        for (source, literal) in [
            ("", "''"),
            ("  +1x\t", "'  +1x\\t'"),
            ("12__3", "'12__3'"),
            ("+_1", "'+_1'"),
            ("1_", "'1_'"),
            ("²", "'²'"),
            ("½", "'½'"),
            ("四", "'四'"),
            ("\u{301}", "'\u{301}'"),
            ("\u{e0100}", "'\u{e0100}'"),
            ("\u{88f}", "'\\u088f'"),
            ("\u{11de0}", "'\\U00011de0'"),
            ("\u{33479}", "'\\U00033479'"),
            ("🐍", "'🐍'"),
            ("\0", "'\\x00'"),
            ("\t", "'\\t'"),
            ("\n", "'\\n'"),
            ("\u{1c}1", "'\\x1c1'"),
            ("'", "\"'\""),
            ("\"", "'\"'"),
        ] {
            let source = Str::new(source);
            // SAFETY: source is rooted; take/message transfer owned handles.
            unsafe {
                assert_eq!(imre_int_parse(&source), 1);
                let error = imre_error_take();
                assert!(!error.is_null());
                assert_eq!(imre_exception_matches(error, Kind::ValueError as u32), 1);
                let message = StrOwner::from_raw(imre_exception_message(error));
                assert_eq!(
                    message.as_str(),
                    format!("invalid literal for int() with base 10: {literal}")
                );
                objects::imre_object_release(error);
                assert_eq!(imre_error_pending(), 0);
            }
        }
        let source = Str::from("é".repeat(220));
        // SAFETY: source is rooted; take/message transfer owned handles.
        unsafe {
            assert_eq!(imre_int_parse(&source), 1);
            let error = imre_error_take();
            assert!(!error.is_null());
            let message = StrOwner::from_raw(imre_exception_message(error));
            assert_eq!(
                message.as_str(),
                format!(
                    "invalid literal for int() with base 10: '{}",
                    "é".repeat(199)
                )
            );
            objects::imre_object_release(error);
        }
    }

    #[test]
    fn integers_promote_and_demote_without_losing_values() {
        let a = Int::new(BigInt::from(MAX_SMALL));
        let b = Int::new(BigInt::from(1));
        // SAFETY: test-owned handles satisfy the ABI borrowing contract.
        let sum = Int(unsafe { imre_int_binary(a.0, b.0, 0) });
        assert_eq!(sum.big().as_ref(), &BigInt::from(1_u64 << 62));
        assert!(sum.as_small().is_none());
        // SAFETY: test-owned handles satisfy the ABI borrowing contract.
        let original = Int(unsafe { imre_int_binary(sum.0, b.0, 1) });
        assert_eq!(original.as_small(), Some(MAX_SMALL));
    }

    #[test]
    fn floor_division_and_remainder_match_python_signs() {
        for (a, b, q, r) in [(-7, 3, -3, 2), (7, -3, -3, -2), (-7, -3, 2, -1)] {
            let (a, b) = (Int::new(a.into()), Int::new(b.into()));
            // SAFETY: all arguments are live, owned integers.
            let quotient = Int(unsafe { imre_int_binary(a.0, b.0, 3) });
            // SAFETY: all arguments are live, owned integers.
            let remainder = Int(unsafe { imre_int_binary(a.0, b.0, 4) });
            assert_eq!(quotient.as_small(), Some(q));
            assert_eq!(remainder.as_small(), Some(r));
        }
    }

    #[test]
    fn divmod_promotes_the_overflowing_signed_quotient() {
        for n in [i128::from(MIN_SMALL), i128::MIN] {
            let (a, b) = (Int::new(n.into()), Int::from(-1));
            let mut pair = [0; 2];
            // SAFETY: both integers are rooted and both output words are writable.
            assert_eq!(unsafe { imre_int_divmod(a.0, b.0, &mut pair) }, 1);
            let [q, r] = pair.map(Int);
            assert_eq!(*q.big(), -BigInt::from(n));
            assert_eq!(r.as_small(), Some(0));
        }
    }

    #[test]
    fn zero_integer_divisors_report_the_python_message() {
        let zero = Int::small(0).unwrap();
        for numerator in [Int::small(7).unwrap(), Int::new(BigInt::from(1) << 130_u32)] {
            for op in [Some(3), Some(4), None] {
                // SAFETY: both integer handles remain live. Take the owned error and message.
                unsafe {
                    if let Some(op) = op {
                        assert_eq!(imre_int_binary(numerator.0, zero.0, op), 1);
                    } else {
                        let mut pair = [0; 2];
                        assert_eq!(imre_int_divmod(numerator.0, zero.0, &mut pair), 0);
                        assert_eq!(pair, [0; 2]);
                    }
                    let error = imre_error_take();
                    assert_eq!(
                        imre_exception_matches(error, Kind::ZeroDivisionError as u32),
                        1
                    );
                    let message = StrOwner::from_raw(imre_exception_message(error));
                    assert_eq!(message.as_str(), "division by zero");
                    objects::imre_object_release(error);
                }
            }
        }
    }

    #[test]
    fn shifts_validate_counts_and_preserve_big_integer_owners() {
        for (value, count, operation, kind) in [
            (BigInt::from(0), BigInt::from(-1), 8, Kind::ValueError),
            (
                BigInt::from(0),
                -(BigInt::from(1) << 130_u32),
                9,
                Kind::ValueError,
            ),
            (
                BigInt::from(1),
                BigInt::from(1) << 130_u32,
                8,
                Kind::OverflowError,
            ),
            (
                BigInt::from(-1),
                BigInt::from(i64::MAX),
                8,
                Kind::OverflowError,
            ),
        ] {
            let value = Int::new(value);
            let count = Int::new(count);
            // SAFETY: the operands remain rooted; a failed integer call returns
            // tagged zero and the pending exception transfers one owned handle.
            unsafe {
                assert_eq!(imre_int_binary(value.0, count.0, operation), 1);
                assert_eq!(imre_error_pending(), 1);
                let error = imre_error_take();
                assert_eq!(imre_exception_matches(error, kind as u32), 1);
                objects::imre_object_release(error);
            }
        }
        let owner = crate::wide_owner(BigInt::from(1) << 130_u32);
        let value = Int(Shared::into_raw(owner.clone()) as Word);
        let zero = Int::small(0).unwrap();
        // SAFETY: zero shifting returns an independent owner of the live input.
        let copy = Int(unsafe { imre_int_binary(value.0, zero.0, 8) });
        assert_eq!(Shared::strong_count(&owner), 3);
        drop(value);
        assert_eq!(copy.big().as_ref(), &owner.0);
        drop(copy);
        assert_eq!(Shared::strong_count(&owner), 1);
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_i32_guard_checks_every_value_and_current_mutations() {
        let list = imre_list_new();
        // SAFETY: all values remain rooted during insertion, and the sole list
        // owner is released after the final check. Guards acquire no owners.
        unsafe {
            assert_eq!(imre_list_all_i32(std::ptr::null(), 1, 2049, 3), 0);
            assert_eq!(imre_list_all_i32(list, 1, 2049, 3), 1);
            for value in [i32::MIN as i64, -1, 0, i32::MAX as i64] {
                let value = Int::small(value).unwrap();
                imre_list_append(list, value.0);
            }
            assert_eq!(imre_list_all_i32(list, 1, 2049, 3), 1);
            for value in [
                BigInt::from(i32::MIN) - 1,
                BigInt::from(i32::MAX) + 1,
                BigInt::from(1) << 100_u32,
                -(BigInt::from(1) << 100_u32),
            ] {
                let value = Int::new(value);
                imre_list_append(list, value.0);
                assert_eq!(imre_list_all_i32(list, 1, 2049, 3), 0);
                drop(Int(imre_list_pop(list)));
                assert_eq!(imre_list_all_i32(list, 1, 2049, 3), 1);
            }
            imre_list_release(list);
        }
    }

    #[test]
    fn immediate_walk_proof_follows_the_owner_and_expires_before_promotion() {
        for size in [1, 40] {
            let list = new_list((0..size).map(|_| Int::from(1)).collect());
            let zero = Int::from(0);
            let one = Int::from(1);
            let stop = Int::from(128);
            let large = Int::new(BigInt::from(1_u128 << 100));
            let mut len = 0;
            // SAFETY: only immediate slots are overwritten without the
            // ordinary owner protocol. Each raw view ends before mutation
            // through another handle, and the owner stays rooted.
            unsafe {
                assert_eq!(imre_list_all_i32(list, zero.0, stop.0, one.0), 1);
                let data = imre_list_walk_view(list, &mut len);
                assert_eq!(len, size);
                data.write(Int::from(MAX_SMALL).0);
                assert_eq!(imre_list_all_i32(list, zero.0, stop.0, one.0), 0);
                imre_list_walk_view(list, &mut len);
                assert_eq!(len, size);
                assert_eq!(imre_list_set(list, zero.0, large.0), 1);
                imre_list_walk_view(list, &mut len);
                assert_eq!(len, size | UNCHECKED_WALK);
                assert_eq!(imre_list_set(list, zero.0, one.0), 1);
                imre_list_walk_view(list, &mut len);
                assert_eq!(len, size);
                imre_list_end_walk(list);
                assert_eq!((*list).0.flags.get() & WIDTH_PROOFS, 0);
                imre_list_walk_view(list, &mut len);
                imre_list_update_view(list, &mut len);
                assert_eq!((*list).0.flags.get() & WIDTH_PROOFS, 0);
                imre_list_release(list);
            }
        }
    }

    #[test]
    fn cached_walk_preserves_only_proven_tags_across_alias_stores() {
        for n in [2, 129] {
            let list = new_list(vec![Int::from(1); n]);
            let zero = Int::from(0);
            let one = Int::from(1);
            let wide = Int::new(BigInt::from(1_u128 << 80));
            let largest = Int::from(MAX_SMALL);
            let mut len = 0;
            // SAFETY: the list and all values stay live until release.
            // Every pointer returned by a view is immediately discarded.
            unsafe {
                imre_list_cached_walk(list, &mut len);
                assert_eq!(len, n | UNCHECKED_WALK);
                imre_list_walk_view(list, &mut len);
                assert_eq!(len, n);
                assert_eq!(imre_list_set(list, zero.0, one.0), 1);
                assert_eq!(imre_list_add_at(list, zero.0, one.0), 1);
                assert_eq!(imre_list_copy_index(list, 1, 0), 1);
                imre_list_cached_walk(list, &mut len);
                assert_eq!(len, n);
                assert_eq!(imre_list_set(list, zero.0, largest.0), 1);
                imre_list_cached_walk(list, &mut len);
                assert_eq!(len, n);
                assert_eq!(imre_list_add_at(list, zero.0, one.0), 1);
                imre_list_cached_walk(list, &mut len);
                assert_eq!(len, n | UNCHECKED_WALK);
                assert_eq!(imre_list_set(list, zero.0, one.0), 1);
                imre_list_walk_view(list, &mut len);
                assert_eq!(len, n);
                assert_eq!(imre_list_set(list, one.0, wide.0), 1);
                assert_eq!(imre_list_copy_index(list, 0, 1), 1);
                imre_list_cached_walk(list, &mut len);
                assert_eq!(len, n | UNCHECKED_WALK);
                imre_list_release(list);
            }
        }
    }

    #[test]
    fn indexed_add_invalidates_cached_i32_width() {
        let list = new_list(vec![Int::from(i64::from(i32::MAX))]);
        let zero = Int::from(0);
        let one = Int::from(1);
        // SAFETY: all inputs remain rooted until the list's final release.
        unsafe {
            assert_eq!(imre_list_all_i32(list, zero.0, one.0, one.0), 1);
            assert_eq!(imre_list_add_at(list, zero.0, one.0), 1);
            assert_eq!(imre_list_all_i32(list, zero.0, one.0, one.0), 0);
            imre_list_release(list);
        }
    }

    #[test]
    fn list_i32_guard_bounds_scanning_without_raising_range_errors() {
        let list = imre_list_new();
        let zero = Int::small(0).unwrap();
        let one = Int::small(1).unwrap();
        let nine = Int::small(9).unwrap();
        let negative = Int::small(-1).unwrap();
        let huge = Int::new(BigInt::from(1) << 140_u32);
        // SAFETY: the exact list and integer arguments stay rooted. The guard
        // returns only a predicate and must never consume owners or raise.
        unsafe {
            for _ in 0..33 {
                imre_list_append(list, zero.0);
            }
            assert_eq!(imre_list_all_i32(list, zero.0, one.0, one.0), 0);
            assert_eq!(imre_list_all_i32(list, zero.0, nine.0, one.0), 1);
            assert_eq!(imre_list_all_i32(list, zero.0, one.0, one.0), 1);
            assert_eq!(imre_list_all_i32(list, nine.0, zero.0, negative.0), 1);
            assert_eq!(imre_list_all_i32(list, zero.0, zero.0, one.0), 0);
            assert_eq!(imre_list_all_i32(list, zero.0, nine.0, zero.0), 0);
            assert_eq!(imre_list_all_i32(list, zero.0, huge.0, one.0), 0);
            assert_eq!(imre_error_pending(), 0);
            imre_list_release(list);
        }
    }

    #[test]
    fn live_range_hints_share_a_budget_and_return_it_on_release() {
        let zero = Int::small(0).unwrap();
        let stop = Int::small(MAX_SMALL).unwrap();
        let one = Int::small(1).unwrap();
        let first = imre_list_new();
        let second = imre_list_new();
        let third = imre_list_new();
        // SAFETY: each list has one live owner, and all range words are
        // immediate integers. Release each list through exactly one path.
        unsafe {
            let reserve = |list| imre_list_reserve_range(list, zero.0, stop.0, one.0, 1);
            for list in [first, second, third] {
                reserve(list);
            }
            assert_eq!(
                (&*first).0.with(IntWords::capacity),
                MAX_REUSED_LIST_CAPACITY
            );
            assert_eq!(
                (&*second).0.with(IntWords::capacity),
                MAX_REUSED_LIST_CAPACITY
            );
            assert_eq!((&*third).0.with(IntWords::capacity), INLINE_INTS);
            imre_list_release(first);
            reserve(third);
            assert_eq!(
                (&*third).0.with(IntWords::capacity),
                MAX_REUSED_LIST_CAPACITY
            );
            drop(ListOwner::from_raw(second));
            imre_list_release(third);
        }
        assert_eq!(RANGE_HINT_SLOTS.with(Cell::get), 0);
    }

    #[test]
    fn range_capacity_hint_is_bounded_and_preserves_existing_values() {
        let list = imre_list_new();
        let zero = Int::small(0).unwrap();
        let one = Int::small(1).unwrap();
        let three = Int::small(3).unwrap();
        let negative = Int::small(-1).unwrap();
        let maximum = Int::small(MAX_SMALL).unwrap();
        let huge = Int::new(BigInt::from(1) << 140_u32);
        // SAFETY: exact handles stay rooted, capacity reads cannot reenter,
        // and the final release destroys the sole list owner.
        unsafe {
            imre_list_reserve_range(std::ptr::null(), zero.0, three.0, one.0, 2);
            imre_list_reserve_range(list, zero.0, three.0, zero.0, 2);
            imre_list_reserve_range(list, zero.0, huge.0, one.0, 2);
            assert_eq!((&*list).0.with(IntWords::capacity), INLINE_INTS);
            imre_list_reserve_range(list, three.0, zero.0, negative.0, 2);
            assert_eq!((&*list).0.with(IntWords::capacity), 6);
            assert_eq!(imre_list_len(list), zero.0);
            imre_list_append(list, huge.0);
            imre_list_reserve_range(list, zero.0, maximum.0, one.0, usize::MAX);
            assert_eq!((&*list).0.with(IntWords::capacity), 6);
            assert_eq!(
                Int::borrow(imre_list_borrow_index(list, 0)).big(),
                huge.big()
            );
            drop(Int(imre_list_pop(list)));
            imre_list_reserve_range(list, zero.0, maximum.0, one.0, usize::MAX);
            assert_eq!((&*list).0.with(IntWords::capacity), 32_768);
            assert_eq!(imre_list_len(list), zero.0);
            assert_eq!(imre_error_pending(), 0);
            imre_list_release(list);
        }
    }

    #[test]
    fn container_ownership_survives_replacement_and_release() {
        let big = Int::new(BigInt::from(1_u64 << 63));
        let list = imre_list_new();
        let zero = Int::new(BigInt::zero());
        // SAFETY: handles are live; each acquired reference is released once below.
        unsafe {
            imre_list_append(list, big.0);
            let saved = Int(imre_list_get(list, zero.0));
            assert_eq!(imre_list_set(list, zero.0, zero.0), 1);
            imre_list_release(list);
            drop(big);
            assert_eq!(saved.big().as_ref(), &BigInt::from(1_u64 << 63));
        }
    }

    #[test]
    fn indexed_stores_acquire_before_replacing_the_only_stored_owner() {
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&big);
        let word = Shared::as_ptr(&big) as Word;
        let list = imre_list_new();
        // SAFETY: the list roots the integer after its original owner is dropped.
        // Decoded zero is a native index; every acquired result is released.
        unsafe {
            imre_list_append(list, word);
            drop(big);
            assert_eq!(imre_list_set_index(list, 1, word), 0);
            clear_index_error();
            assert_eq!(weak.strong_count(), 1);
            let huge = Int::new(BigInt::from(1_u128 << 100));
            assert_eq!(imre_list_set(list, huge.0, word), 0);
            clear_index_error();
            assert_eq!(weak.strong_count(), 1);
            let before_start = Int::small(-2).unwrap();
            assert_eq!(imre_list_set(list, before_start.0, word), 0);
            clear_index_error();
            assert_eq!(weak.strong_count(), 1);
            let last = Int::small(-1).unwrap();
            assert_eq!(imre_list_set(list, last.0, word), 1);
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(imre_list_borrow_index(list, 0), word);
            assert_eq!(imre_list_set_index(list, 0, word), 1);
            let saved = Int(imre_list_get_index(list, 0));
            assert_eq!(imre_list_set_index(list, 0, Int::small(7).unwrap().0), 1);
            assert_eq!(Int(imre_list_len(list)).as_small(), Some(1));
            imre_list_release(list);
            assert_eq!(saved.big().as_ref(), &BigInt::from(1_u128 << 100));
            assert!(weak.upgrade().is_some());
            drop(saved);
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn borrowed_indices_and_list_copy_preserve_bigint_owners() {
        let source = crate::wide_owner(BigInt::from(1_u128 << 100));
        let displaced = crate::wide_owner(BigInt::from(1_u128 << 120));
        let source_weak = Shared::downgrade(&source);
        let displaced_weak = Shared::downgrade(&displaced);
        let list = imre_list_new();
        // SAFETY: the list roots both integers after their original owners are
        // dropped. Borrowed words are consumed before any list mutation; owned
        // results and the list reference are each released exactly once.
        unsafe {
            imre_list_append(list, Shared::as_ptr(&source) as Word);
            imre_list_append(list, Shared::as_ptr(&displaced) as Word);
            drop(source);
            drop(displaced);
            assert_eq!(imre_list_copy_index(list, 2, 0), 0);
            clear_index_error();
            assert_eq!(source_weak.strong_count(), 1);
            assert_eq!(displaced_weak.strong_count(), 1);
            assert_eq!(imre_list_copy_index(list, 1, 2), 0);
            clear_index_error();
            assert_eq!(source_weak.strong_count(), 1);
            assert_eq!(displaced_weak.strong_count(), 1);
            {
                let borrowed = Int::borrow(imre_list_borrow_index(list, 0));
                assert_eq!(borrowed.big().as_ref(), &BigInt::from(1_u128 << 100));
                assert_eq!(source_weak.strong_count(), 1);
            }
            assert_eq!(imre_list_copy_index(list, 0, 0), 1);
            assert_eq!(source_weak.strong_count(), 1);
            assert_eq!(imre_list_copy_index(list, 1, 0), 1);
            assert_eq!(source_weak.strong_count(), 2);
            assert!(displaced_weak.upgrade().is_none());
            assert_eq!(imre_list_set_index(list, 0, Int::small(7).unwrap().0), 1);
            assert_eq!(source_weak.strong_count(), 1);
            {
                let borrowed = Int::borrow(imre_list_borrow_index(list, 1));
                let last = Int::small(-1).unwrap();
                assert_eq!(imre_list_borrow(list, last.0), borrowed.0);
                assert_eq!(borrowed.big().as_ref(), &BigInt::from(1_u128 << 100));
                assert_eq!(source_weak.strong_count(), 1);
            }
            let saved = Int(imre_list_get_index(list, 1));
            imre_list_release(list);
            assert_eq!(saved.big().as_ref(), &BigInt::from(1_u128 << 100));
            assert_eq!(source_weak.strong_count(), 1);
            drop(saved);
        }
        assert!(source_weak.upgrade().is_none());
    }

    #[test]
    fn append_windows_publish_small_words_and_keep_owned_bigint_reads() {
        let list = imre_list_new();
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&big);
        let mut window = ListAppendWindow {
            owner: std::ptr::null(),
            next: std::ptr::null_mut(),
            end: std::ptr::null_mut(),
        };
        // SAFETY: the list stays rooted. Only the open window touches its
        // reserved allocation until the initialized prefix has been committed.
        unsafe {
            (&*list).0.with_mut(|words| words.reserve(4));
            assert_eq!(imre_list_append_open_window(list, 1, &mut window), 1);
            assert_eq!(window.owner, list);
            assert_ne!(window.next, window.end);
            window.next.write(Int::small(7).unwrap());
            window.next = window.next.add(1);
            imre_list_commit_append_window(&mut window);
            window.owner = std::ptr::null();
            assert_eq!(imre_list_tail_open_window(list, &mut window), 15);
            assert_eq!(window.owner, list);
            imre_list_commit_append_window(&mut window);
            window.owner = std::ptr::null();
            let word = Shared::as_ptr(&big) as Word;
            assert_eq!(imre_list_append_open_window(list, word, &mut window), 1);
            assert!(window.owner.is_null());
            let tail = imre_list_tail_open_window(list, &mut window);
            assert_eq!(tail, word);
            assert!(window.owner.is_null());
            drop(big);
            imre_list_release(list);
            assert!(weak.upgrade().is_some());
            imre_int_release(tail);
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn appending_owned_integers_transfers_one_reference_even_across_growth() {
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&big);
        let list = imre_list_new();
        // SAFETY: each successful append takes an independent owner.
        unsafe {
            for _ in 0..65 {
                let item = Shared::into_raw(big.clone()) as usize;
                assert_eq!(imre_list_append_owned(list, item), 1);
            }
            assert_eq!(Shared::strong_count(&big), 66);
            drop(big);
            assert!(weak.upgrade().is_some());
            imre_list_release(list);
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn proven_list_reads_borrow_boundary_values_without_acquiring_owners() {
        let big = crate::wide_owner(BigInt::from(1_u128 << 100));
        let weak = Shared::downgrade(&big);
        let list = imre_list_new();
        // SAFETY: the empty view is never dereferenced. All later reads are
        // in bounds and finish before the list or any element is released.
        unsafe {
            assert!(imre_list_data_readonly(list).is_aligned());
            imre_list_append(list, Int::small(MIN_SMALL).unwrap().0);
            imre_list_append(list, Shared::as_ptr(&big) as Word);
            imre_list_append(list, Int::small(MAX_SMALL).unwrap().0);
            drop(big);
            assert_eq!(
                Int::borrow(imre_list_borrow_index_proven(list, 0)).as_small(),
                Some(MIN_SMALL)
            );
            assert_eq!(
                Int::borrow(imre_list_borrow_index_proven(list, 1))
                    .big()
                    .as_ref(),
                &BigInt::from(1_u128 << 100)
            );
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(
                Int::borrow(imre_list_borrow_index_proven(list, 2)).as_small(),
                Some(MAX_SMALL)
            );
            let words = imre_list_data_readonly(list);
            for index in 0..3 {
                assert_eq!(
                    *words.add(index),
                    imre_list_borrow_index_proven(list, index)
                );
            }
            assert_eq!(weak.strong_count(), 1);
            imre_list_release(list);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_error_words_distinguish_numeric_zero_and_allow_recovery() {
        let list = imre_list_new();
        let zero = Int::small(0).unwrap();
        let last = Int::small(-1).unwrap();
        let before_start = Int::small(-2).unwrap();
        let huge = Int::new(BigInt::from(1_u8) << 100_u32);
        // SAFETY: list and index inputs stay rooted. Successful zero results
        // are immediate integers; error words are inspected without adoption,
        // and each pending exception is cleared before the next fallible call.
        unsafe {
            imre_list_append(list, zero.0);
            assert_eq!(imre_list_get(list, last.0), 1);
            assert_eq!(imre_list_get_index(list, 0), 1);
            assert_eq!(imre_list_borrow_index(list, 0), 1);
            assert_eq!(imre_error_pending(), 0);
            assert_eq!(imre_list_get(list, before_start.0), 0);
            clear_index_error();
            assert_eq!(imre_list_get(list, huge.0), 0);
            clear_index_error();
            assert_eq!(imre_list_get_index(list, 1), 0);
            clear_index_error();
            assert_eq!(imre_list_borrow_index(list, 1), 0);
            clear_index_error();
            assert_eq!(imre_list_set(list, last.0, zero.0), 1);
            assert_eq!(imre_list_pop(list), 1);
            assert_eq!(imre_error_pending(), 0);
            assert_eq!(imre_list_pop(list), 0);
            clear_index_error();
            imre_list_append(list, zero.0);
            assert_eq!(imre_list_pop(list), 1);
            assert_eq!(imre_error_pending(), 0);
            imre_list_release(list);
        }
    }
}
