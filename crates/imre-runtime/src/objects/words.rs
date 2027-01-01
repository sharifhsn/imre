//! Ownership for concrete, compiler-described machine words.
//!
//! Stored containers carry one kind per homogeneous buffer, or one static kind
//! per record field. Only temporary owners carry their own kind. Bit 256 marks
//! a nullable value; optional booleans use 0=None, 1=False, and 2=True.
//! Bare float words hold all binary64 bits; nullable floats instead own an Rc<f64>.
//! A signed machine-integer field holds all i64 bits directly. It can
//! never use zero as absence or carry an integer owner.

use crate::{StrOwner, Word};
use smallvec::SmallVec;
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use super::{Bytes, Int, List, Object, Str, deferred_diff::Deferred, fail, records, unions};

pub(super) const NULLABLE: u32 = 256;

type RowOwner = Box<super::structs::Rows>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct WordKind(u16);

impl WordKind {
    pub(super) const STR: Self = Self(3);
    pub(super) const OBJECT: Self = Self(5);

    // Private to Words. A deferred list stores a plan instead of element words.
    // Only the compiler's fixed-word layout can emit this non-nullable
    // kind. Ordinary Python integers retain the tagged kind 2.
    const SIGNED_WORD: u32 = 15;
    const DEFERRED: Self = Self(u16::MAX);
    const STRUCT_ROWS: Self = Self(u16::MAX - 1);

    pub(super) fn new(kind: u32) -> Self {
        if kind & !NULLABLE > 14 && kind != Self::SIGNED_WORD {
            fail("SystemError", "invalid concrete word representation");
        }
        Self(kind as u16)
    }

    pub(super) fn raw(self) -> u32 {
        u32::from(self.0)
    }

    /// These representations can be copied and dropped as raw machine words.
    pub(super) fn is_bitwise_copy(self) -> bool {
        matches!(self.base(), 0 | 1 | 10 | Self::SIGNED_WORD) || self.raw() == 7
    }

    pub(super) fn can_queue_release(self) -> bool {
        matches!(self.base(), 5 | 6 | 9 | 14)
    }

    pub(super) fn base(self) -> u32 {
        self.raw() & !NULLABLE
    }

    /// Nonnullable handles whose LLVM record field is a pointer.
    fn is_pointer_field(self) -> bool {
        matches!(self.0, 3..=6 | 8 | 11..=14)
    }

    /// Reads the compiler's concrete field storage without reinterpreting pointer
    /// bytes as an integer. Nonnullable reference fields use LLVM pointer stores;
    /// the explicit cast exposes their provenance before word-based reclamation.
    /// Nullable references already use integer words with an explicit ptrtoint.
    ///
    /// # Safety
    /// `field` is an aligned, readable record slot stored using this descriptor's
    /// LLVM representation, or its initial all-zero state.
    pub(super) unsafe fn read_record_field(self, field: *const Word) -> Word {
        if self.is_pointer_field() {
            // SAFETY: this exact descriptor denotes a pointer-typed field.
            unsafe { field.cast::<*const ()>().read() as Word }
        } else if self.0 == 7 {
            // SAFETY: nonnullable float fields use LLVM double storage.
            unsafe { field.cast::<f64>().read().to_bits() as Word }
        } else {
            // SAFETY: scalar, Int, and nullable fields use machine-word storage.
            unsafe { field.read() }
        }
    }

    /// Validates scalar and null encodings; handle provenance remains an ABI
    /// precondition, as it cannot be established from an address alone.
    fn validate(self, word: Word) {
        let nullable = self.raw() & NULLABLE != 0;
        let valid = match self.base() {
            0 => word == 0,
            1 => word <= if nullable { 2 } else { 1 },
            2..=6 | 8..=14 => word != 0 || nullable,
            7 | Self::SIGNED_WORD => true,
            _ => unreachable!(),
        };
        if !valid {
            fail("SystemError", "invalid concrete word value");
        }
    }

    /// Acquires a statically typed borrowed value before a container can replace
    /// its last owner. The returned temporary releases on every early return.
    pub(super) unsafe fn acquire(self, word: Word) -> OwnedWord {
        self.validate(word);
        // SAFETY: the caller roots a value with this exact representation.
        unsafe { self.retain(word) };
        OwnedWord { word, kind: self }
    }

    /// # Safety
    /// `word` uses this exact scalar representation or is a rooted handle of
    /// this kind. Zero is also the safe uninitialized state of owning fields.
    pub(super) unsafe fn retain(self, word: Word) {
        if word == 0 {
            return;
        }
        // SAFETY: the caller supplies each handle's exact allocation kind.
        unsafe {
            match self.base() {
                0 | 1 | 10 | Self::SIGNED_WORD => {}
                2 => {
                    if word & 1 == 0 {
                        crate::imre_int_retain(word);
                    }
                }
                3 | 11 => StrOwner::increment_strong_count(word as *const Str),
                4 => crate::ListOwner::increment_strong_count(word as *const List),
                5 => crate::ObjectOwner::increment_strong_count(word as *const Object),
                6 | 12 | 13 | 14 => records::imre_record_retain(word as *const Word),
                7 if self.raw() & NULLABLE != 0 => Rc::increment_strong_count(word as *const f64),
                7 => {}
                8 => crate::retain_bytes(word as *const Bytes),
                9 => unions::imre_union_retain(word),
                _ => unreachable!(),
            }
        }
    }

    /// # Safety
    /// Consumes one reference of this kind, or accepts zero for an absent or
    /// uninitialized value. Cleanup never installs a pending language error.
    pub(super) unsafe fn release(self, word: Word) {
        if word == 0 {
            return;
        }
        // SAFETY: the caller transfers the exact owned reference selected here.
        unsafe {
            match self.base() {
                0 | 1 | 10 | Self::SIGNED_WORD => {}
                2 => drop(Int(word)),
                3 | 11 => StrOwner::decrement_strong_count(word as *const Str),
                4 => crate::imre_list_release(word as *const List),
                5 => records::release_object_word(crate::ObjectOwner::from_raw(
                    word as *const Object,
                )),
                6 | 12 | 13 | 14 => records::imre_record_release(word as *const Word),
                7 if self.raw() & NULLABLE != 0 => Rc::decrement_strong_count(word as *const f64),
                7 => {}
                8 => crate::release_bytes(word as *const Bytes),
                9 => unions::imre_union_release(word),
                _ => unreachable!(),
            }
        }
    }
}

/// An acquired temporary; persistent buffers store only its transferred word.
pub(super) struct OwnedWord {
    pub(super) word: Word,
    pub(super) kind: WordKind,
}

impl OwnedWord {
    /// Transfers this owner into a fresh record field using the LLVM slot type.
    ///
    /// # Safety
    /// The destination is an uninitialized slot of this exact descriptor.
    pub(super) unsafe fn initialize_record_field(self, field: *mut Word) {
        let kind = self.kind;
        let word = self.into_word();
        // SAFETY: this is the inverse of WordKind::read_record_field.
        unsafe {
            if kind.is_pointer_field() {
                field.cast::<*const ()>().write(word as *const ());
            } else if kind.raw() == 7 {
                field.cast::<f64>().write(f64::from_bits(word as u64));
            } else {
                field.write(word);
            }
        }
    }

    pub(super) fn into_word(self) -> Word {
        ManuallyDrop::new(self).word
    }

    /// # Safety
    /// Transfers an already-owned, correctly typed word into this temporary.
    pub(super) unsafe fn from_owned(word: Word, kind: WordKind) -> Self {
        Self { word, kind }
    }
}

impl Clone for OwnedWord {
    fn clone(&self) -> Self {
        // SAFETY: this owner keeps the initialized word live throughout acquisition.
        unsafe { self.kind.acquire(self.word) }
    }
}

impl Drop for OwnedWord {
    fn drop(&mut self) {
        // SAFETY: this temporary owns exactly the transferred reference.
        unsafe { self.kind.release(self.word) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringOrder {
    Unknown,
    Scanned,
    Ascending,
    Unsorted,
}

/// A homogeneous buffer; the descriptor is shared by all element words.
/// Three words fit inline; spilling preserves their existing owned references.
#[repr(C)]
pub(super) struct Words {
    // Twice the saturated length, plus one when the buffer lives inside the handle.
    header: u32,
    pub(super) kind: WordKind,
    // Fits beside the nine-bit word kind without growing a sequence handle.
    string_order: Cell<StringOrder>,
    pub(super) mock_call_list: Cell<bool>,
    pub(super) values: SmallVec<[Word; 3]>,
}

impl Words {
    pub(super) fn new(kind: u32) -> Self {
        Self {
            header: 1,
            kind: WordKind::new(kind),
            string_order: Cell::new(StringOrder::Unknown),
            mock_call_list: Cell::new(false),
            values: SmallVec::new(),
        }
    }

    /// An inline buffer can never have a saturated length. Reserve its unused
    /// header value for an owned plan, keeping the ordinary sequence layout.
    pub(super) fn deferred(plan: Deferred) -> Result<Self, super::Error> {
        let owner = crate::fallible_box::try_box(plan).map_err(|_| super::Error::memory_error())?;
        let mut words = Self::new(3);
        words.header = u32::MAX;
        words.kind = WordKind::DEFERRED;
        words.values.push(Box::into_raw(owner) as Word);
        Ok(words)
    }

    pub(super) fn from_rows(rows: super::structs::Rows) -> Self {
        Self::with_rows(RowOwner::new(rows))
    }

    pub(super) fn try_from_rows(rows: super::structs::Rows) -> super::exceptions::Result<Self> {
        crate::fallible_box::try_box(rows)
            .map(Self::with_rows)
            .map_err(|_| super::Error::memory_error())
    }

    fn with_rows(rows: RowOwner) -> Self {
        let mut words = Self::new(6);
        words.kind = WordKind::STRUCT_ROWS;
        words.values.push(RowOwner::into_raw(rows) as Word);
        words.update_header();
        words
    }

    pub(super) fn rows(&self) -> Option<&super::structs::Rows> {
        (self.kind == WordKind::STRUCT_ROWS).then(|| {
            // SAFETY: only from_rows installs this sentinel and owned box.
            unsafe { &*(self.values[0] as *const super::structs::Rows) }
        })
    }

    pub(super) fn rows_mut(&mut self) -> Option<&mut super::structs::Rows> {
        (self.kind == WordKind::STRUCT_ROWS).then(|| {
            // SAFETY: the unique Words borrow exclusively owns this box.
            unsafe { &mut *(self.values[0] as *mut super::structs::Rows) }
        })
    }

    pub(super) fn plan(&self) -> Option<&Deferred> {
        if self.kind == WordKind::DEFERRED {
            debug_assert_eq!(self.header, u32::MAX);
            debug_assert_eq!(self.values.len(), 1);
            // SAFETY: only deferred() installs this sentinel and owned box.
            Some(unsafe { &*(self.values[0] as *const Deferred) })
        } else {
            None
        }
    }

    /// Packed rows and deferred operations store a private handle in the
    /// buffer. Only ordinary sequences already contain the element words.
    #[inline]
    pub(super) fn direct(&self) -> bool {
        self.kind.0 < WordKind::STRUCT_ROWS.0
    }

    #[inline]
    pub(super) fn resolved(&self) -> Result<&Self, super::exceptions::Error> {
        if self.direct() {
            return Ok(self);
        }
        self.resolve_view()
    }

    /// Keep materialization off the common path for reads of an existing buffer.
    #[inline(never)]
    fn resolve_view(&self) -> Result<&Self, super::exceptions::Error> {
        if let Some(rows) = self.rows() {
            return Ok(rows.boxed());
        }
        self.plan().map_or(Ok(self), Deferred::ordered)
    }

    /// A mutating alias gets its own ordinary buffer. Copies share only the
    /// immutable snapshot and retain independent list identities and contents.
    #[inline]
    pub(super) fn resolve_mut(&mut self) -> Result<(), super::exceptions::Error> {
        if self.kind.0 < WordKind::STRUCT_ROWS.0 {
            return Ok(());
        }
        self.resolve_mut_view()
    }

    #[inline(never)]
    fn resolve_mut_view(&mut self) -> Result<(), super::exceptions::Error> {
        if let Some(rows) = self.rows_mut() {
            *self = rows.take_boxed()?;
        } else if let Some(plan) = self.plan() {
            *self = Self::copy_strings([plan.ordered()?])?;
        }
        Ok(())
    }

    /// Acquire all owners together when each output word can then be copied directly.
    ///
    /// # Safety
    /// Each word must be rooted and use the exact representation of this buffer.
    #[inline]
    unsafe fn retain_block(&self, words: &[Word], copies: usize) -> bool {
        // SAFETY: the caller supplies rooted words of this buffer's declared kind.
        unsafe {
            match self.kind.base() {
                3 | 11 => StrOwner::retain_repeated_words(words, copies),
                4 => crate::ListOwner::retain_repeated_words(words, copies),
                5 => crate::ObjectOwner::retain_repeated_words(words, copies),
                _ => return self.kind.is_bitwise_copy(),
            }
        }
        true
    }

    /// Append a pre-sized piece of a shallow copy, including repeated references.
    ///
    /// # Safety
    /// All source values are live, match the destination kind and are disjoint
    /// from its storage. The caller has reserved capacity for the entire copy.
    #[inline]
    pub(super) unsafe fn extend_rooted(&mut self, words: &[Word]) {
        debug_assert!(words.len() <= self.values.capacity() - self.values.len());
        // SAFETY: all source owners are rooted until copied into our fresh buffer.
        if unsafe { self.retain_block(words, 1) } {
            self.values.extend_from_slice(words);
        } else {
            for &word in words {
                // SAFETY: the caller guarantees a live value of the specified kind.
                self.values
                    .push(unsafe { self.kind.acquire(word) }.into_word());
            }
        }
    }

    /// Repeat the resolved sequence, acquiring shared owners only for reference-bearing kinds.
    pub(super) fn repeated(&self, count: usize) -> Result<Self, super::exceptions::Error> {
        let length = self
            .values
            .len()
            .checked_mul(count)
            .filter(|&length| length <= super::MAX_LIST_LEN)
            .ok_or_else(|| super::Error::new(super::Kind::MemoryError, "list is too large"))?;
        let mut result = Self::new(self.kind.raw());
        result
            .values
            .try_reserve_exact(length)
            .map_err(|_| super::exceptions::Error::allocation())?;
        if length == 0 {
            return Ok(result);
        }
        // The full result has capacity before any additional strong owners are acquired.
        // SAFETY: the buffer roots every word with its declared kind.
        if unsafe { self.retain_block(&self.values, count) } {
            if let [word] = self.values.as_slice() {
                result.values.resize(length, *word);
            } else {
                for _ in 0..count {
                    result.values.extend_from_slice(&self.values);
                }
            }
        } else {
            for _ in 0..count {
                for &word in &self.values {
                    // SAFETY: the source buffer owns a rooted word of this homogeneous kind.
                    result
                        .values
                        .push(unsafe { self.kind.acquire(word) }.into_word());
                }
            }
        }
        Ok(result)
    }

    pub(super) fn copy_strings<const N: usize>(
        sources: [&Self; N],
    ) -> Result<Self, super::exceptions::Error> {
        let length = sources.iter().map(|words| words.values.len()).sum();
        if length > super::MAX_LIST_LEN {
            return Err(super::Error::memory_error());
        }
        let mut result = Self::new(3);
        result
            .values
            .try_reserve_exact(length)
            .map_err(|_| super::exceptions::Error::memory_error())?;
        for source in sources {
            debug_assert!(source.plan().is_none());
            source.check_kind(3);
            for part in source.values.chunks(4096) {
                if N > 1 {
                    super::stdlib::check_interrupt()?;
                }
                for &word in part {
                    // SAFETY: each resolved list roots these exact strings.
                    unsafe { crate::StrOwner::increment_strong_count(word as *const Str) };
                    result.values.push(word);
                }
            }
        }
        result.update_header();
        Ok(result)
    }

    /// Borrows each exact string together with its independently owned word.
    pub(super) fn strings(&self) -> impl Iterator<Item = (Word, &Str)> {
        self.check_kind(3);
        self.values.iter().map(|&word| {
            // SAFETY: the exact descriptor proves each element is a rooted string.
            (word, unsafe { &*(word as *const Str) })
        })
    }

    /// Deferred words live in their plan even when their resolved list is
    /// small. Its inline bit must never address the plan pointer as an element.
    pub(super) fn resolved_header(&self) -> Result<u32, super::exceptions::Error> {
        self.plan().map_or(Ok(self.header), |plan| {
            Ok(Self::header_for(plan.len()?, false))
        })
    }

    /// An empty inline buffer normally has header 1. Publishing length zero
    /// without its inline flag lets a later append/pop remain observable to sort.
    pub(super) fn sorting_empty(kind: u32) -> Self {
        let mut empty = Self::new(kind);
        empty.header = 0;
        empty
    }

    pub(super) fn is_sorting_empty(&self) -> bool {
        self.header == 0 && self.values.is_empty() && !self.values.spilled()
    }

    /// Publish a fully initialized buffer after bulk initialization by a decoder or splitter.
    /// Bulk producers build initialized, owned record words before publication.
    /// Convert homogeneous struct outputs too, including schema-decoded lists.
    pub(super) fn pack_structs(&mut self) -> super::exceptions::Result<()> {
        if self.kind.raw() != 6 || self.values.is_empty() {
            return Ok(());
        }
        // SAFETY: kind six guarantees initialized, rooted native record payloads.
        let layout = unsafe { records::descriptor(self.values[0] as *const Word) };
        if !layout.is_value_struct() {
            return Ok(());
        }
        let mut rows = super::structs::Rows::new(layout);
        for &word in &self.values {
            // SAFETY: all words share the immutable exact class and are rooted by self.
            rows.append(unsafe { rows.payload(word as *const Word) })?;
        }
        *self = Self::from_rows(rows);
        Ok(())
    }

    pub(super) fn into_object(self) -> crate::ObjectOwner {
        crate::ObjectOwner::new(Object(super::StorageCell::new(self.into_storage())))
    }

    /// Finish the header and optional packing without allocating the surrounding owner.
    pub(super) fn into_storage(mut self) -> super::Storage {
        // The original boxed list remains usable if optional packing cannot allocate.
        let _ = self.pack_structs();
        if self.kind != WordKind::DEFERRED {
            self.update_header();
        }
        super::Storage::Sequence(self)
    }

    /// A saturated header defers to the full-width buffer length in the runtime.
    pub(super) fn update_header(&mut self) {
        debug_assert_ne!(self.kind, WordKind::DEFERRED);
        self.header = if let Some(rows) = self.rows() {
            Self::header_for(rows.len(), false)
        } else {
            Self::header_for(self.values.len(), !self.values.spilled())
        };
    }

    fn header_for(length: usize, inline: bool) -> u32 {
        let length = length.min(i32::MAX as usize) as u32;
        (length << 1) | u32::from(inline)
    }

    /// Checks the private compiler/runtime contract before transferring a value.
    pub(super) fn check_kind(&self, kind: u32) {
        if self.kind != WordKind::new(kind) {
            fail("SystemError", "sequence element representation changed");
        }
    }

    /// Every mutation of a published sequence invalidates its ordering proof.
    pub(super) fn forget_order(&mut self) {
        *self.string_order.get_mut() = StringOrder::Unknown;
    }

    /// Checks ascending order once for a resolved string sequence. A mutable
    /// borrow clears the proof before exposing its element words.
    pub(super) fn strings_ascending(&self) -> bool {
        match self.string_order.get() {
            StringOrder::Ascending => true,
            StringOrder::Unsorted => false,
            StringOrder::Unknown | StringOrder::Scanned => {
                let sorted = self.strings().map(|(_, text)| text).is_sorted();
                self.string_order.set(if sorted {
                    StringOrder::Ascending
                } else {
                    StringOrder::Unsorted
                });
                sorted
            }
        }
    }

    /// Tests exact string membership, checking for ascending order only after
    /// a previous search read a substantial part of the list.
    ///
    /// # Safety
    /// The caller roots every word as a non-null, immutable string throughout.
    pub(super) unsafe fn contains_string(&self, needle: &Str) -> bool {
        debug_assert_eq!(self.kind.raw(), 3);
        // SAFETY: the list independently roots every exact string being compared.
        let text = |word: Word| unsafe { &*(word as *const Str) };
        let scan = || {
            self.values.iter().position(|&word| {
                let item = text(word);
                std::ptr::eq(item, needle) || item == needle
            })
        };
        if self.values.len() < 64 {
            return scan().is_some();
        }
        if self.string_order.get() == StringOrder::Unknown {
            let hit = scan();
            if hit.unwrap_or(self.values.len()) >= self.values.len() / 2 {
                self.string_order.set(StringOrder::Scanned);
            }
            return hit.is_some();
        }
        if !self.strings_ascending() {
            return scan().is_some();
        }
        self.values
            .binary_search_by(|&word| text(word).cmp(needle))
            .is_ok()
    }
}

#[repr(C)]
pub struct SequenceLayout {
    header: Word,
    inline_words: Word,
}

/// Acknowledge the launcher before user code runs. Only programs that access
/// sequence storage directly need the runtime's header and inline-buffer offsets.
#[unsafe(no_mangle)]
pub extern "C" fn imre_typed_start(want_original: u32, layout: Option<&mut SequenceLayout>) {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let args = crate::run_start::wait_for_cleanup(want_original != 0);
        if want_original != 0 {
            super::args::save_launcher_arguments(args);
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = want_original;
    crate::initialize_io();
    if let Some(layout) = layout {
        *layout = sequence_layout();
    }
}

fn sequence_layout() -> SequenceLayout {
    let mut sample = Words::new(0);
    sample.values.push(0);
    // One non-owning word fits inline and needs no destructor.
    let storage = ManuallyDrop::new(super::Storage::Sequence(sample));
    let super::Storage::Sequence(words) = &*storage else {
        unreachable!()
    };
    let base = std::ptr::from_ref(&*storage).addr();
    SequenceLayout {
        header: (std::ptr::from_ref(&words.header).addr() - base) as Word,
        inline_words: (words.values.as_ptr().addr() - base) as Word,
    }
}

impl Words {
    pub(super) fn clear_integer_rows(&mut self) {
        assert_eq!(self.kind.base(), 4);
        for &word in self.values.iter().rev() {
            // SAFETY: the buffer owns each list word. Null denotes an
            // absent value or a slot whose owner was transferred.
            unsafe { crate::imre_list_release(word as *const List) };
        }
        self.values.clear();
    }
}

impl Drop for Words {
    fn drop(&mut self) {
        if self.kind == WordKind::STRUCT_ROWS {
            // SAFETY: the sentinel transfers the unique Rows allocation back to Box.
            drop(unsafe { RowOwner::from_raw(self.values[0] as *mut super::structs::Rows) });
            return;
        }
        if self.kind == WordKind::DEFERRED {
            // SAFETY: the deferred header owns exactly this one boxed plan.
            drop(unsafe { Box::from_raw(self.values[0] as *mut Deferred) });
            return;
        }
        if self.kind.is_bitwise_copy() {
            return;
        }
        if self.kind.raw() == 3 {
            for &word in self.values.iter().rev().filter(|&&word| word != 0) {
                // SAFETY: each non-transferred word owns a string. The raw
                // word buffer itself has no element destructor.
                unsafe { StrOwner::decrement_strong_count(word as *const Str) };
            }
            return;
        }
        if self.kind.base() == 4 {
            self.clear_integer_rows();
            return;
        }
        if self.values.spilled() && self.kind.can_queue_release() {
            records::release_sequence_words(self.kind, std::mem::take(&mut self.values).into_vec());
            return;
        }
        for word in self.values.drain(..).rev() {
            // SAFETY: each buffer word owns its declared value independently.
            unsafe { self.kind.release(word) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_fields_own_no_pointer_bits() {
        let kind = WordKind::new(WordKind::SIGNED_WORD);
        assert!(kind.is_bitwise_copy());
        assert!(!kind.can_queue_release());
        for number in [0_i64, 8, -8, i64::MAX, i64::MIN, i64::MIN + 4] {
            // SAFETY: initialized untagged integers carry no pointer owner.
            unsafe {
                let mut field = 0;
                let value = kind.acquire(number as Word);
                value.clone().initialize_record_field(&mut field);
                drop(value);
                assert_eq!(kind.read_record_field(&field) as i64, number);
                kind.release(field);
            }
        }
    }

    #[test]
    fn repeated_nullable_words_keep_each_alias_alive() {
        let owner = StrOwner::new(Str::const_new("alias"));
        let mut source = Words::new(NULLABLE | 3);
        let first = StrOwner::into_raw(owner.clone()) as Word;
        let second = StrOwner::into_raw(owner.clone()) as Word;
        source.values.extend_from_slice(&[first, 0, second]);

        let Ok(result) = source.repeated(3) else {
            panic!("small repetition must fit")
        };
        assert_eq!(StrOwner::strong_count(&owner), 9);
        assert_eq!(result.values.as_slice(), &[first, 0, second].repeat(3));
        drop(source);
        assert_eq!(StrOwner::strong_count(&owner), 7);
        drop(result);
        assert_eq!(StrOwner::strong_count(&owner), 1);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn inline_words_fit_the_existing_object_layout() {
        assert_eq!(std::mem::size_of::<Words>(), 40);
        assert_eq!(std::mem::size_of::<Object>(), 48);
        assert_eq!(Words::header_for(0, false), 0);
        assert_eq!(
            Words::header_for(i32::MAX as usize - 1, false),
            u32::MAX - 3
        );
        assert_eq!(Words::header_for(i32::MAX as usize, false), u32::MAX - 1);
        assert_eq!(Words::header_for(usize::MAX, false), u32::MAX - 1);
    }

    #[test]
    fn sequence_spill_preserves_aliases_views_and_transferred_owners() {
        use super::super::{
            imre_seq_append, imre_seq_borrow, imre_seq_data_readonly, imre_seq_len, imre_seq_new,
            imre_seq_pop,
        };

        // SAFETY: every handle stays rooted, readonly views end before mutation,
        // and each new or popped owner is adopted exactly once.
        unsafe {
            let child = crate::ObjectOwner::from_raw(imre_seq_new(1));
            let weak = crate::ObjectOwner::downgrade(&child);
            let word = crate::ObjectOwner::as_ptr(&child) as Word;
            let sequence = crate::ObjectOwner::from_raw(imre_seq_new(5));
            let alias = crate::ObjectOwner::clone(&sequence);
            let layout = sequence_layout();
            let cached = crate::ObjectOwner::as_ptr(&sequence)
                .byte_add(layout.header)
                .cast::<u32>();
            assert_eq!(cached.read(), 1);
            for _ in 0..3 {
                imre_seq_append(crate::ObjectOwner::as_ptr(&sequence), word, 5);
            }
            assert_eq!(cached.read(), 7);
            assert_eq!(crate::ObjectOwner::strong_count(&child), 4);
            assert!(!sequence.0.with(|storage| {
                storage
                    .sequence()
                    .ok()
                    .expect("fixture sequence")
                    .values
                    .spilled()
            }));
            {
                let view = imre_seq_data_readonly(crate::ObjectOwner::as_ptr(&sequence));
                assert_eq!(
                    view,
                    crate::ObjectOwner::as_ptr(&sequence)
                        .byte_add(layout.inline_words)
                        .cast()
                );
                assert_eq!(std::slice::from_raw_parts(view, 3), &[word; 3]);
                assert_eq!(
                    imre_seq_borrow(
                        crate::ObjectOwner::as_ptr(&sequence),
                        crate::Int::from(-3).into_raw()
                    ),
                    word
                );
            }

            imre_seq_append(crate::ObjectOwner::as_ptr(&alias), word, 5);
            assert_eq!(cached.read(), 8);
            assert_eq!(crate::ObjectOwner::strong_count(&child), 5);
            assert!(sequence.0.with(|storage| {
                storage
                    .sequence()
                    .ok()
                    .expect("fixture sequence")
                    .values
                    .spilled()
            }));
            assert_eq!(
                Int(imre_seq_len(crate::ObjectOwner::as_ptr(&sequence))).as_small(),
                Some(4)
            );
            {
                let view = imre_seq_data_readonly(crate::ObjectOwner::as_ptr(&alias));
                assert_eq!(std::slice::from_raw_parts(view, 4), &[word; 4]);
                assert_eq!(
                    imre_seq_borrow(
                        crate::ObjectOwner::as_ptr(&alias),
                        crate::Int::from(3).into_raw()
                    ),
                    word
                );
            }

            let popped = crate::ObjectOwner::from_raw(imre_seq_pop(crate::ObjectOwner::as_ptr(
                &alias,
            )) as *const Object);
            assert_eq!(cached.read(), 6); // Popping preserves spilled storage.
            assert!(crate::ObjectOwner::ptr_eq(&child, &popped));
            assert_eq!(crate::ObjectOwner::strong_count(&child), 5);
            assert_eq!(
                Int(imre_seq_len(crate::ObjectOwner::as_ptr(&sequence))).as_small(),
                Some(3)
            );
            drop(child);
            drop(sequence);
            assert_eq!(crate::ObjectOwner::strong_count(&popped), 4);
            drop(alias);
            assert_eq!(crate::ObjectOwner::strong_count(&popped), 1);
            drop(popped);
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn deferred_header_never_exposes_the_plan_as_an_inline_string() {
        use super::super::deferred_diff::{
            imre_ndiff_deferred, imre_seq_resolve_header, imre_str_list_copy,
        };
        use super::super::{imre_seq_append, imre_seq_data_readonly};

        let held = StrOwner::new(Str::new("rooted"));
        let weak = StrOwner::downgrade(&held);
        let input = Words::new(3).into_object();
        // SAFETY: all handles remain rooted through their last access. The
        // buffer pointer is read before either the list or a copy is changed.
        unsafe {
            imre_seq_append(
                crate::ObjectOwner::as_ptr(&input),
                StrOwner::as_ptr(&held) as Word,
                3,
            );
            let diff = crate::ObjectOwner::from_raw(imre_ndiff_deferred(
                crate::ObjectOwner::as_ptr(&input),
                crate::ObjectOwner::as_ptr(&input),
            ));
            let copy =
                crate::ObjectOwner::from_raw(imre_str_list_copy(crate::ObjectOwner::as_ptr(&diff)));
            drop(held);
            drop(input);
            let layout = sequence_layout();
            let handle = crate::ObjectOwner::as_ptr(&diff);
            assert_eq!(
                handle.byte_add(layout.header).cast::<u32>().read(),
                u32::MAX
            );
            let borrowed = super::super::imre_seq_borrow(handle, crate::Int::from(-1).into_raw());
            assert_eq!((&*(borrowed as *const Str)).as_str(), "  rooted");
            assert_eq!(imre_seq_resolve_header(handle), 2);
            let data = imre_seq_data_readonly(handle);
            assert_ne!(data, handle.byte_add(layout.inline_words).cast());
            assert_eq!((&*(data.read() as *const Str)).as_str(), "  rooted");
            drop(diff);
            assert!(weak.upgrade().is_some());
            drop(copy);
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn float_words_distinguish_unboxed_bits_from_optional_owners() {
        let bare = WordKind::new(7);
        let nullable = WordKind::new(NULLABLE | 7);
        for bits in [0, 1_u64 << 63, 0x7ff8_0000_0000_0042, u64::MAX] {
            let value = f64::from_bits(bits);
            // SAFETY: bare descriptors accept all f64 bits and read double fields.
            unsafe {
                let owner = bare.acquire(bits as Word);
                assert_eq!(owner.word, bits as Word);
                assert_eq!(
                    bare.read_record_field(std::ptr::from_ref(&value).cast()),
                    bits as Word
                );
            }
            let boxed = Rc::new(value);
            let word = Rc::as_ptr(&boxed) as Word;
            // SAFETY: boxed roots this exact optional-float allocation.
            let owner = unsafe { nullable.acquire(word) };
            assert_eq!(Rc::strong_count(&boxed), 2);
            drop(owner);
            assert_eq!(Rc::strong_count(&boxed), 1);
        }
        // SAFETY: zero denotes absence for the nullable descriptor.
        drop(unsafe { nullable.acquire(0) });
    }
}
