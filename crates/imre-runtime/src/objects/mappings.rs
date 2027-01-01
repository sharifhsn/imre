//! Typed immutable-key hash tables with insertion-ordered dictionary entries.
//!
//! Keys are monomorphized once per table; values are plain owned words with one
//! shared descriptor. Sets store no value words. Each iterator owns a cursor
//! that the table can adjust when it removes vacant entries.
use crate::Word;

use crate::StrOwner;
use std::fmt::{self, Write};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::LazyLock;

#[cfg(target_arch = "x86_64")]
mod ascii_gather;
mod counters;
mod labels;
mod ranking;
mod record_hash;
mod sorted_rows;
mod word_sets;

use hashbrown::HashTable;
use std::cell::{Cell, OnceCell};
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};

use super::exceptions::{Error, Kind};
use super::words::{NULLABLE, OwnedWord, WordKind};
use super::{Bytes, Int, List, Object, Storage, StorageCell, Str, fail, object};

pub(super) type StringPairs = Vec<(StrOwner, StrOwner)>;

#[derive(Clone)]
pub(crate) struct IntKey(pub(crate) Int);

impl PartialEq for IntKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.word() == other.word()
            || (self.0.as_small().is_none()
                && other.0.as_small().is_none()
                && self.0.cmp(&other.0).is_eq())
    }
}
impl Eq for IntKey {}
impl Hash for IntKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Every immediate already carries a low tag bit. Zero introduces
        // a boxed integer without misaligning later tuple fields.
        if self.0.as_small().is_some() {
            self.word().hash(state);
        } else {
            0_usize.hash(state);
            self.0.big().hash(state);
        }
    }
}

/// Hash the immutable scalar keys admitted by the compiler's Mapping
/// display and lookup checks. Equal booleans and integers, as well as
/// string enums and their text values, must enter the same bucket.
///
/// # Safety
/// The owning box roots an exact scalar without any user callbacks.
unsafe fn hash_boxed_scalar<H: Hasher>(field: &OwnedWord, state: &mut H) {
    let word = field.word;
    // SAFETY: the compiler admits only the following rooted scalar kinds.
    unsafe {
        match field.kind.raw() {
            // None contributes no payload bytes, as in Hash for ().
            0 => {}
            1 => IntKey::borrow((word << 1) | 1).hash(state),
            2 => IntKey::borrow(word).hash(state),
            3 => (&*(word as *const Str)).as_bytes().hash(state),
            8 => (&*(word as *const Bytes)).hash(state),
            10 => match super::string_enums::string_value(word) {
                Some(value) => value.as_bytes().hash(state),
                None => word.hash(state),
            },
            14 => word.hash(state),
            _ => unreachable!("checked scalar mapping key"),
        }
    }
}

/// Path keys compare by spelling; logger keys compare by object identity.
/// Rooting the first inserted object keeps both its spelling and address valid.
#[derive(Clone)]
struct ObjectKey(crate::ObjectOwner);

impl PartialEq for ObjectKey {
    fn eq(&self, other: &Self) -> bool {
        if crate::ObjectOwner::ptr_eq(&self.0, &other.0) {
            return true;
        }
        // SAFETY: both owners root their objects; neither comparison runs callbacks.
        unsafe {
            self.0.0.with(|left| {
                other.0.0.with(|right| match (left, right) {
                    (Storage::ObjectValue(a), Storage::ObjectValue(b)) => {
                        super::boxed_values::equal((a.kind, a.word), (b.kind, b.word))
                    }
                    (Storage::ObjectValue(_), _) | (_, Storage::ObjectValue(_)) => false,
                    (Storage::Logger(_) | Storage::LogManager(_) | Storage::Socket(_), _)
                    | (_, Storage::Logger(_) | Storage::LogManager(_) | Storage::Socket(_)) => {
                        false
                    }
                    (left, right) => left.path_equal(right),
                })
            })
        }
    }
}
impl Eq for ObjectKey {}
impl Hash for ObjectKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // SAFETY: the key roots this object throughout the nonreentrant hash.
        unsafe {
            self.0.0.with(|key| match key {
                Storage::Logger(_) | Storage::LogManager(_) | Storage::Socket(_) => {
                    crate::ObjectOwner::as_ptr(&self.0).hash(state)
                }
                Storage::ObjectValue(field) => hash_boxed_scalar(field, state),
                path => path.hash_path(state),
            })
        };
    }
}

/// A record key roots its concrete allocation. Structural keys have
/// immutable comparison fields. Identity keys never inspect their fields.
struct TupleKey(*const Word);

impl Clone for TupleKey {
    fn clone(&self) -> Self {
        // SAFETY: this key roots one initialized record.
        unsafe { super::records::imre_record_retain(self.0) };
        Self(self.0)
    }
}
impl Drop for TupleKey {
    fn drop(&mut self) {
        // SAFETY: every nonborrowed key owns one independently acquired record.
        unsafe { super::records::imre_record_release(self.0) };
    }
}
/// # Safety
/// The rooted record has immutable comparison fields or identity semantics.
unsafe fn hash_tuple<H: Hasher>(value: *const Word, state: &mut H) -> Result<(), Error> {
    let mut pending = smallvec::SmallVec::<[_; 2]>::new();
    let mut current = (value, 0);
    'tuples: loop {
        let (value, position) = current;
        // SAFETY: the root owns every tuple in the traversal and its descriptor.
        let layout = unsafe { super::records::descriptor(value) };
        let length = layout.len();
        if layout.identity_key() || layout.has_toml_hash() || layout.hashed_record_key() {
            if layout.hashed_record_key() {
                // Compiler-only pair. Hash the saved result, never mutable fields.
                // Tuple equality still visits the owner on collisions.
                debug_assert_eq!(length, 2);
                // SAFETY: the first element is the owned int returned by SlotHash.
                unsafe { IntKey::borrow(*value) }.hash(state);
            } else if layout.identity_key() {
                // The table pins a nonmoving record for as long as it is a key.
                value.hash(state);
            } else {
                // SAFETY: the key boundary prepares this frozen record's cached hash.
                let cached = unsafe { *value.add(length) };
                debug_assert_ne!(cached, 0);
                cached.hash(state);
            }
            let Some(next) = pending.pop() else {
                return Ok(());
            };
            current = next;
            continue;
        }
        if position == 0 {
            // A tuple can compare equal across descriptors, including an exact
            // display and a fresh tuple built by iteration. Frame the fields
            // with their count instead of the address of the allocation.
            length.hash(state);
        }
        // SAFETY: a rooted record's semantic metadata is immutable and static.
        let semantics = unsafe { layout.semantics.as_ref() };
        for index in position..length {
            // SAFETY: the static layout covers each initialized concrete field.
            unsafe {
                if semantics.is_some_and(|s| s.kind == 0 && (*s.fields.add(index)).flags & 1 == 0) {
                    continue;
                }
                let kind = WordKind::new(*layout.kinds.add(index));
                let word = kind.read_record_field(value.add(index));
                let raw = kind.raw();
                if raw & NULLABLE != 0 {
                    (word != 0).hash(state);
                    if word == 0 {
                        continue;
                    }
                }
                match raw & !NULLABLE {
                    0 | 1 | 10 => word.hash(state),
                    2 => IntKey::borrow(word).hash(state),
                    3 => {
                        let text = StrOwner::borrow(word);
                        if let Some(packed) = packed_key(text.as_bytes()) {
                            packed.hash(state);
                        } else if text.len() < crate::string_cache::MIN_HASH_BYTES {
                            // Neither marker can encode a short UTF-8 key.
                            u64::MAX.hash(state);
                            text.hash(state);
                        } else {
                            (u64::MAX - 1).hash(state);
                            text.table_hash().hash(state);
                        }
                    }
                    5 => ObjectKey::borrow(word).hash(state),
                    6 => {
                        if index + 1 < length {
                            pending.try_reserve(1).map_err(|_| Error::memory_error())?;
                            pending.push((value, index + 1));
                        }
                        current = (word as *const Word, 0);
                        continue 'tuples;
                    }
                    7 if layout.is_value_struct() => super::structs::float_key(word).hash(state),
                    8 => (&*(word as *const Bytes)).hash(state),
                    9 => {
                        let (member, kind) = super::unions::member(word);
                        let hash = match kind.base() {
                            1 => member as i64,
                            2 => crate::python_hash::integer_hash(&Int::borrow(member)),
                            _ => unreachable!("only bool | int is a hashable union field"),
                        };
                        hash.hash(state);
                    }
                    _ => unreachable!("the checker excludes mutable and float tuple keys"),
                }
            }
        }
        let Some(next) = pending.pop() else {
            return Ok(());
        };
        current = next;
    }
}

/// Convert a key error at the boundary of a fallible table operation.
trait TableKeyError {
    fn into_error(self) -> Error;
}

impl TableKeyError for std::convert::Infallible {
    fn into_error(self) -> Error {
        match self {}
    }
}

impl TableKeyError for Error {
    fn into_error(self) -> Error {
        self
    }
}

trait TableKey {
    /// Exact scalar keys can be hashed and compared without raising a Python exception.
    type Error: TableKeyError;

    fn try_hash(&self) -> Result<u64, Self::Error>;

    fn try_eq(&self, other: &Self) -> Result<bool, Self::Error>;
}

/// Infallible table keys may choose how they feed the process-keyed hasher.
trait InfallibleKey: Eq + Hash {
    fn same_key(&self, other: &Self) -> bool {
        self == other
    }

    fn table_hash(&self) -> u64 {
        HASHER.hash_one(self)
    }
}

impl InfallibleKey for Word {}
impl InfallibleKey for IntKey {
    #[inline]
    fn table_hash(&self) -> u64 {
        // An immediate already includes its tag. Feed SipHash one full word
        // instead of a tag byte and an unaligned payload.
        if self.0.as_small().is_some() {
            word_hasher().hash(&self.word().to_le_bytes())
        } else if let Some(n) = self.0.as_i128().and_then(|v| i64::try_from(v).ok()) {
            // Canonical boxed i64s have different top two bits. Dropping
            // the sign is reversible within this range and leaves an even
            // word, disjoint from every odd immediate. Packed rows and
            // standalone digits use exactly the same keyed hash.
            word_hasher().hash(&(n << 1).to_le_bytes())
        } else {
            HASHER.hash_one(self)
        }
    }
}
impl InfallibleKey for ObjectKey {}
impl InfallibleKey for crate::BytesOwner {}

impl InfallibleKey for StrOwner {
    fn same_key(&self, other: &Self) -> bool {
        if Self::ptr_eq(self, other) {
            return true;
        }
        let (left, right) = (self.as_bytes(), other.as_bytes());
        if left.len() != right.len() {
            return false;
        }
        // Two overlapping fixed-width loads compare every byte of a short key.
        match left.len() {
            4..=8 => {
                left.first_chunk::<4>() == right.first_chunk::<4>()
                    && left.last_chunk::<4>() == right.last_chunk::<4>()
            }
            9..=16 => {
                left.first_chunk::<8>() == right.first_chunk::<8>()
                    && left.last_chunk::<8>() == right.last_chunk::<8>()
            }
            _ => left == right,
        }
    }

    fn table_hash(&self) -> u64 {
        crate::string_cache::table_hash(self, string_hash)
    }
}

/// Up to eight UTF-8 bytes fit losslessly into one word. The 0xff
/// terminator cannot appear in text, even when a key contains NULs.
#[inline]
fn packed_key(bytes: &[u8]) -> Option<u64> {
    let shift = bytes.len().wrapping_sub(4);
    if shift <= 4 {
        let first = u32::from_le_bytes(*bytes.first_chunk::<4>().unwrap());
        let last = u32::from_le_bytes(*bytes.last_chunk::<4>().unwrap());
        let suffix = (u64::from(last) | (0xff << 32)) << (shift * 8);
        Some(u64::from(first) | suffix)
    } else if bytes.len() < 4 {
        Some(
            bytes
                .iter()
                .rev()
                .fold(0xff, |n, &b| (n << 8) | u64::from(b)),
        )
    } else {
        None
    }
}

fn string_hash(key: &str) -> u64 {
    #[cfg(test)]
    tests::HASHED_BYTES.set(tests::HASHED_BYTES.get() + key.len());
    match packed_key(key.as_bytes()) {
        Some(packed) => HASHER.hash_one(packed),
        None => HASHER.hash_one(key),
    }
}

impl<T: InfallibleKey> TableKey for T {
    type Error = std::convert::Infallible;

    fn try_hash(&self) -> Result<u64, Self::Error> {
        Ok(self.table_hash())
    }

    fn try_eq(&self, other: &Self) -> Result<bool, Self::Error> {
        Ok(self.same_key(other))
    }
}

impl TableKey for TupleKey {
    type Error = Error;

    fn try_hash(&self) -> Result<u64, Self::Error> {
        let mut state = word_hasher();
        // SAFETY: the key keeps its checked record live throughout hashing.
        unsafe { hash_tuple(self.0, &mut state) }?;
        Ok(state.finish())
    }

    fn try_eq(&self, other: &Self) -> Result<bool, Self::Error> {
        // SAFETY: both keys root checked records. Identity ignores all fields.
        unsafe { super::values::try_equal(self.0 as Word, other.0 as Word, WordKind::new(6)) }
    }
}

/// Only the table's exact immutable key representation implements this.
trait ScalarKey: Clone + TableKey {
    const KIND: u32;
    fn label(&self) -> Option<&str> {
        None
    }
    fn word(&self) -> Word;
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self>;
    unsafe fn from_owned(word: Word) -> Self;
    fn into_word(self) -> Word;
}
// Only representations with no valid zero word can reserve it for
// None. In particular, this contract does not extend to bool or float.
trait NonzeroKey: ScalarKey + InfallibleKey {}
impl NonzeroKey for IntKey {}
impl NonzeroKey for StrOwner {}
impl NonzeroKey for crate::BytesOwner {}

impl<K: NonzeroKey> InfallibleKey for Option<K> {}

impl<K: NonzeroKey> ScalarKey for Option<K> {
    const KIND: u32 = NULLABLE | K::KIND;

    fn word(&self) -> Word {
        self.as_ref().map_or(0, ScalarKey::word)
    }

    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        if word == 0 {
            return ManuallyDrop::new(None);
        }
        // SAFETY: the caller roots the exact underlying key. Move its
        // borrowed handle directly into a non-dropping nullable view.
        let key = unsafe { K::borrow(word) };
        ManuallyDrop::new(Some(ManuallyDrop::into_inner(key)))
    }

    unsafe fn from_owned(word: Word) -> Self {
        if word == 0 {
            None
        } else {
            // SAFETY: the caller transfers a live owner of the declared K.
            Some(unsafe { K::from_owned(word) })
        }
    }

    fn into_word(self) -> Word {
        self.map_or(0, ScalarKey::into_word)
    }
}

// Enum tags are immutable scalar keys within their statically checked family.
impl ScalarKey for Word {
    const KIND: u32 = 10;
    fn word(&self) -> Word {
        *self
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        ManuallyDrop::new(word)
    }
    unsafe fn from_owned(word: Word) -> Self {
        word
    }
    fn into_word(self) -> Word {
        self
    }
}
impl ScalarKey for IntKey {
    const KIND: u32 = 2;
    fn word(&self) -> Word {
        self.0.0
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        ManuallyDrop::new(Self(Int(word)))
    }
    unsafe fn from_owned(word: Word) -> Self {
        Self(Int(word))
    }
    fn into_word(self) -> Word {
        self.0.into_raw()
    }
}
impl ScalarKey for StrOwner {
    const KIND: u32 = 3;
    fn label(&self) -> Option<&str> {
        Some(self.as_str())
    }
    fn word(&self) -> Word {
        StrOwner::as_ptr(self) as Word
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        // SAFETY: the caller roots an exact string handle; ManuallyDrop does not consume it.
        ManuallyDrop::new(unsafe { StrOwner::from_raw(word as *const Str) })
    }
    unsafe fn from_owned(word: Word) -> Self {
        // SAFETY: the caller transfers an independently acquired string owner.
        unsafe { StrOwner::from_raw(word as *const Str) }
    }
    fn into_word(self) -> Word {
        StrOwner::into_raw(self) as Word
    }
}
impl ScalarKey for crate::BytesOwner {
    const KIND: u32 = 8;
    fn word(&self) -> Word {
        crate::BytesOwner::as_ptr(self) as Word
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        // SAFETY: the caller roots an exact bytes handle; ManuallyDrop does not consume it.
        ManuallyDrop::new(unsafe { crate::BytesOwner::from_raw(word as *const Bytes) })
    }
    unsafe fn from_owned(word: Word) -> Self {
        // SAFETY: the caller transfers an independently acquired bytes owner.
        unsafe { crate::BytesOwner::from_raw(word as *const Bytes) }
    }
    fn into_word(self) -> Word {
        crate::BytesOwner::into_raw(self) as Word
    }
}

impl ScalarKey for ObjectKey {
    const KIND: u32 = 5;
    fn word(&self) -> Word {
        crate::ObjectOwner::as_ptr(&self.0) as Word
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        // SAFETY: the caller roots the exact object; the borrowed Rc is never dropped.
        ManuallyDrop::new(Self(unsafe {
            crate::ObjectOwner::from_raw(word as *const Object)
        }))
    }
    unsafe fn from_owned(word: Word) -> Self {
        // SAFETY: the caller transfers one independently acquired object owner.
        Self(unsafe { crate::ObjectOwner::from_raw(word as *const Object) })
    }
    fn into_word(self) -> Word {
        crate::ObjectOwner::into_raw(self.0) as Word
    }
}

impl ScalarKey for TupleKey {
    const KIND: u32 = 6;
    fn word(&self) -> Word {
        self.0 as Word
    }
    unsafe fn borrow(word: Word) -> ManuallyDrop<Self> {
        ManuallyDrop::new(Self(word as *const Word))
    }
    unsafe fn from_owned(word: Word) -> Self {
        Self(word as *const Word)
    }
    fn into_word(self) -> Word {
        let word = self.word();
        std::mem::forget(self);
        word
    }
}

// All tables share a randomized SipHash key, like dictionaries in one Python
// process. Immutable entries can pass their hash to another table or a resize.
static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// SipHash with native word writes and process-random keys.
#[inline]
fn word_hasher() -> siphasher::sip::SipHasher13 {
    static KEYS: LazyLock<(u64, u64)> =
        LazyLock::new(|| (HASHER.hash_one(0_u64), HASHER.hash_one(1_u64)));
    let (k0, k1) = *KEYS;
    siphasher::sip::SipHasher13::new_with_keys(k0, k1)
}

struct Entry<K, V> {
    hash: u64,
    key: K,
    value: V,
}

#[derive(Default)]
struct Iterators {
    positions: Vec<Weak<Cell<usize>>>,
    until_prune: usize,
}

enum Cursors {
    Iterators(Iterators),
    Oldest(usize),
}

const MAX_SPECULATIVE_ENTRIES: usize = 1 << 20;

struct Table<K, V> {
    index: HashTable<usize>,
    entries: Vec<Option<Entry<K, V>>>,
    cursors: Cursors,
    /// Integer prefixes can contain vacancies. A sorted string batch has
    /// no integer prefix and may defer its secondary index until a lookup.
    prefix: Prefix,
}

/// A strictly ordered batch needs no probes to establish uniqueness. Keep
/// the reserved buckets with the entries, still empty, until a consumer
/// needs key lookup. Filling the index cannot allocate, call Python or move
/// an entry. Iteration and value-only updates need no bucket writes.
struct DeferredIndex {
    reserved: Cell<HashTable<usize>>,
    ready: OnceCell<HashTable<usize>>,
}

impl DeferredIndex {
    fn get<K, V>(&self, entries: &[Option<Entry<K, V>>]) -> &HashTable<usize> {
        self.ready.get_or_init(|| {
            let mut index = self.reserved.take();
            debug_assert!(index.capacity() >= entries.len());
            for (i, entry) in entries.iter().enumerate() {
                let hash = entry.as_ref().expect("dense batch").hash;
                index.insert_unique(hash, i, |_| unreachable!());
            }
            index
        })
    }
}

#[derive(Default)]
enum Locator {
    #[default]
    Disabled,
    // First untagged key and the nonzero difference between successive keys.
    Stride(i64, i64),
    // Insertion positions for immediate integer residues. u32::MAX is vacant.
    Direct(Vec<u32>),
    Ordered(Box<DeferredIndex>),
    Numbered(labels::Numbered),
}

#[derive(Default)]
struct Prefix {
    locator: Locator,
    end: usize,
    live: usize,
}

// Project low untagged bits. A collision starts the SipHash tail.
// A matching residue alone is never proof of membership.
fn residue(word: Word, capacity: usize) -> usize {
    let low = word >> 1;
    // Only low bits enter the power-of-two bucket index, even on wasm32.
    #[cfg(target_pointer_width = "32")]
    let low = low as usize;
    low & (capacity - 1)
}

/// Generated labels often end with their insertion ordinal. A bounded
/// decimal suffix gives a cheap candidate, never evidence of equality.
/// Recheck every byte and fall back to the regular index on any miss,
/// including a hole left by deletion or an entry moved by compaction.
#[inline]
fn numbered_position<V>(entries: &[Option<Entry<StrOwner, V>>], key: &str) -> Option<usize> {
    if entries.len() < 128 || !key.as_bytes().last()?.is_ascii_digit() {
        return None;
    }
    let mut index = 0u32;
    let mut scale = 1;
    for byte in key.bytes().rev().take(9) {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            break;
        }
        index += u32::from(digit) * scale;
        scale *= 10;
    }
    let index = index as usize;
    let candidate = entries.get(index)?.as_ref()?;
    (candidate.key.as_str() == key).then_some(index)
}

impl Prefix {
    fn new() -> Self {
        Self {
            locator: Locator::Stride(0, 1),
            ..Self::default()
        }
    }

    /// Rediscover the stride in compacted order. If immediate keys break
    /// the progression, try to locate them all by their low bits instead.
    fn compacted(keys: impl Iterator<Item = Word> + Clone, live: usize) -> Self {
        let mut prefix = Self::new();
        for word in keys.clone() {
            if !prefix.append(word) {
                if word & 1 != 0
                    && let Some(direct) = Self::direct(keys, live)
                {
                    return direct;
                }
                // Any pair looks regular. Avoid division for short mixed prefixes.
                return if prefix.live <= 2 {
                    Self::new()
                } else {
                    prefix
                };
            }
        }
        prefix
    }

    /// Bound the index by both the key count and 8 MiB. A wide numeric
    /// span may still be a permutation of a compact set of low bits.
    fn direct(keys: impl Iterator<Item = Word> + Clone, live: usize) -> Option<Self> {
        if !(16..=MAX_SPECULATIVE_ENTRIES).contains(&live) {
            return None;
        }
        let max_size = (1 << (live.ilog2() + 3)).min(2 * MAX_SPECULATIVE_ENTRIES);
        let (mut low, mut high) = (i64::MAX, i64::MIN);
        for word in keys.clone() {
            if word & 1 == 0 {
                return None;
            }
            let key = word as i64 >> 1;
            low = low.min(key);
            high = high.max(key);
            if high - low >= max_size as i64 {
                break;
            }
        }
        let size = if high - low >= max_size as i64 {
            // Quickly reject scattered keys and aligned addresses before
            // allocating. append below still validates *every* residue.
            let mut seen = [false; 256];
            for word in keys.clone().take(32) {
                if word & 1 == 0 || std::mem::replace(&mut seen[residue(word, 256)], true) {
                    return None;
                }
            }
            (2 * live).next_power_of_two().min(max_size)
        } else {
            // Leave room for similarly spaced keys up to the next growth point.
            let span = (high - low) as usize + 1;
            (2 * span).next_power_of_two().min(max_size)
        };
        let mut positions = Vec::new();
        positions.try_reserve_exact(size).ok()?;
        positions.resize(size, u32::MAX);
        let mut prefix = Self {
            locator: Locator::Direct(positions),
            ..Self::default()
        };
        for word in keys {
            if !prefix.append(word) {
                return None;
            }
        }
        Some(prefix)
    }

    fn remove(&mut self, word: Word) {
        if let Locator::Direct(positions) = &mut self.locator {
            let i = residue(word, positions.len());
            positions[i] = u32::MAX;
        }
        self.live -= 1;
    }

    /// Positions are reusable when the prefix covers every live key
    /// without gaps. The new container gets its own mutable index.
    fn copy_dense(&self, count: usize) -> Option<Self> {
        if self.end != count || self.live != count {
            return None;
        }
        let locator = match &self.locator {
            Locator::Disabled | Locator::Ordered(_) | Locator::Numbered(_) => return None,
            Locator::Stride(first, step) => Locator::Stride(*first, *step),
            Locator::Direct(positions) => {
                // popitem can shrink the live prefix without resizing its index.
                if positions.len() > count.saturating_mul(8) {
                    return None;
                }
                let mut copy = Vec::new();
                copy.try_reserve_exact(positions.len()).ok()?;
                copy.extend_from_slice(positions);
                Locator::Direct(copy)
            }
        };
        Some(Self {
            locator,
            end: count,
            live: count,
        })
    }

    fn append(&mut self, word: Word) -> bool {
        if word & 1 == 0 {
            return false;
        }
        match &mut self.locator {
            Locator::Stride(first, step) => {
                let key = word as i64 >> 1;
                // Even the difference of the two tagged-small endpoints fits i64.
                let delta = key - *first;
                match self.end {
                    0 => *first = key,
                    1 if delta != 0 => *step = delta,
                    end if step.checked_mul(end as i64) == Some(delta) => {}
                    _ => return false,
                }
            }
            Locator::Direct(positions) => {
                let i = residue(word, positions.len());
                if positions[i] != u32::MAX || self.end >= u32::MAX as usize {
                    return false;
                }
                positions[i] = self.end as u32;
            }
            Locator::Disabled | Locator::Ordered(_) | Locator::Numbered(_) => return false,
        }
        self.end += 1;
        self.live += 1;
        true
    }

    fn position(&self, word: Word) -> Option<usize> {
        if word & 1 == 0 || self.live == 0 {
            return None;
        }
        let position = match &self.locator {
            Locator::Stride(first, step) => {
                let delta = (word as i64 >> 1) - first;
                if *step == 1 {
                    delta as usize
                } else if delta % step == 0 {
                    (delta / step) as usize
                } else {
                    return None;
                }
            }
            Locator::Direct(positions) => positions[residue(word, positions.len())] as usize,
            Locator::Disabled | Locator::Ordered(_) | Locator::Numbered(_) => return None,
        };
        (position < self.end).then_some(position)
    }
}

// Every live entry needs at least eight bytes, including key-only set entries.
// This retains the compiler's common 2^60-1 bound for container lengths.
const _: () = assert!(size_of::<Option<Entry<IntKey, ()>>>() >= 8);
const _: () = assert!(size_of::<Option<Entry<StrOwner, ()>>>() >= 8);

impl<K: ScalarKey, V: Copy> Table<K, V> {
    fn new() -> Self {
        Self {
            index: HashTable::new(),
            entries: Vec::new(),
            cursors: Cursors::Iterators(Iterators::default()),
            prefix: Prefix::new(),
        }
    }

    fn has_only_prefix(&self) -> bool {
        K::KIND == 2
            && !matches!(self.prefix.locator, Locator::Disabled)
            && self.prefix.end == self.entries.len()
    }

    fn len(&self) -> usize {
        if K::KIND == 3 && matches!(self.prefix.locator, Locator::Ordered(_)) {
            return self.entries.len();
        }
        self.index.len() + if K::KIND == 2 { self.prefix.live } else { 0 }
    }

    fn hash_index(&self) -> &HashTable<usize> {
        if K::KIND == 3
            && let Locator::Ordered(deferred) = &self.prefix.locator
        {
            return deferred.get(&self.entries);
        }
        &self.index
    }

    /// Structural changes end the dense batch. Move the populated index
    /// back into the same storage used by ordinary dictionaries.
    fn materialize_index(&mut self) {
        if K::KIND == 3
            && let Locator::Ordered(deferred) = &mut self.prefix.locator
        {
            deferred.get(&self.entries);
            self.index = deferred.ready.take().unwrap();
            self.prefix.locator = Locator::Disabled;
        }
    }

    /// A deleted key may have been reinserted in the tail. Only return
    /// occupied prefix positions. Heap integers cannot equal these keys.
    fn prefix_position(&self, word: Word) -> Option<usize> {
        if K::KIND != 2 {
            return None;
        }
        let pos = self.prefix.position(word)?;
        (self.entries[pos].as_ref()?.key.word() == word).then_some(pos)
    }

    #[inline(always)]
    fn extend_prefix(&mut self, key: &K, value: V) -> Result<bool, Error> {
        if !self.has_only_prefix() || !self.prefix.append(key.word()) {
            return Ok(false);
        }
        if self.entries.try_reserve(1).is_err() {
            // Undo just the append. A stride with fewer than two slots
            // infers its step again on the next distinct key.
            self.prefix.end -= 1;
            self.prefix.remove(key.word());
            return Err(Error::allocation());
        }
        self.entries.push(Some(Entry {
            hash: 0,
            key: key.clone(),
            value,
        }));
        Ok(true)
    }

    /// The fingerprint rejects most bucket candidates before comparing key values.
    fn position<Q: Eq + ?Sized>(&self, hash: u64, key: &Q) -> Option<usize>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.hash_index()
            .find(hash, |&position| {
                let entry = self.entries[position].as_ref().unwrap();
                entry.hash == hash && entry.key.borrow() == key
            })
            .copied()
    }

    fn key_matches<'a>(
        entries: &'a [Option<Entry<K, V>>],
        hash: u64,
        key: &'a K,
        error: &'a mut Option<K::Error>,
    ) -> impl FnMut(&usize) -> bool + 'a {
        move |&position| {
            let entry = entries[position].as_ref().unwrap();
            entry.hash == hash
                && entry.key.try_eq(key).unwrap_or_else(|err| {
                    // Stop the bucket probe. Its caller checks the error before using the slot.
                    *error = Some(err);
                    true
                })
        }
    }

    fn key_position(&self, hash: u64, key: &K) -> Result<Option<usize>, K::Error> {
        let mut error = None;
        let found = self.hash_index().find(
            hash,
            Self::key_matches(&self.entries, hash, key, &mut error),
        );
        error.map_or(Ok(found.copied()), Err)
    }

    #[inline]
    fn label_position(&self, key: &K) -> Option<usize> {
        if K::KIND == 3
            && let Locator::Numbered(labels) = &self.prefix.locator
            && labels.covers(self.entries.len())
        {
            let i = labels.position(key.label()?)?;
            self.entries.get(i)?.as_ref()?;
            return Some(i);
        }
        None
    }

    /// Reuse the hash on insertion. Prefix hits and misses with an empty
    /// integer index need no hash until a key is actually stored in the tail.
    #[inline]
    fn locate(&self, key: &K) -> Result<(u64, Option<usize>), Error> {
        if K::KIND == 2 {
            let position = self.prefix_position(key.word());
            if position.is_some() || self.index.is_empty() {
                return Ok((0, position));
            }
        } else if let Some(i) = self.label_position(key) {
            return Ok((0, Some(i)));
        }
        let hash = key.try_hash().map_err(TableKeyError::into_error)?;
        let position = self
            .key_position(hash, key)
            .map_err(TableKeyError::into_error)?;
        Ok((hash, position))
    }

    fn reserve(&mut self, additional: usize) -> Result<(), Error> {
        self.materialize_index();
        let entries = &self.entries;
        let tail = entries.len() - self.prefix.end;
        if self.index.len() == tail
            && additional > self.index.capacity() - tail
            && tail > self.index.num_buckets() / 2
        {
            // Read cached hashes in insertion order. Growing the old index in
            // bucket order would do a random access for every resident key.
            // Grow by at least one size even if tombstones consumed capacity.
            let capacity = self
                .index
                .num_buckets()
                .max(tail.saturating_add(additional));
            let mut index = HashTable::new();
            index
                .try_reserve(capacity, |_| unreachable!())
                .map_err(|_| Error::allocation())?;
            self.index = index;
            self.rebuild_index();
        } else {
            self.index
                .try_reserve(additional, |&i| entries[i].as_ref().unwrap().hash)
                .map_err(|_| Error::allocation())?;
        }
        self.entries
            .try_reserve(additional)
            .map_err(|_| Error::allocation())
    }

    fn insert_absent(&mut self, mut hash: u64, key: K, value: V) -> Result<(), Error> {
        self.compact();
        // A few missing keys can end an otherwise dense progression. At
        // geometric growth points try indexing the prefix and tail together.
        // Only reuse insertion positions when there are no vacant slots.
        if K::KIND == 2
            && self.entries.len() == self.entries.capacity()
            && !self.index.is_empty()
            && !matches!(self.prefix.locator, Locator::Disabled)
            && self.len() == self.entries.len()
            && let Some(prefix) = Prefix::direct(
                self.entries.iter().flatten().map(|entry| entry.key.word()),
                self.entries.len(),
            )
        {
            self.prefix = prefix;
            self.index = HashTable::new();
        }
        if self.extend_prefix(&key, value)? {
            return Ok(());
        }
        if K::KIND == 2 && hash == 0 {
            hash = key.try_hash().map_err(TableKeyError::into_error)?;
        }
        self.reserve(1)?;
        let position = self.entries.len();
        let entries = &self.entries;
        self.index
            .insert_unique(hash, position, |&i| entries[i].as_ref().unwrap().hash);
        self.prefix.locator.observe_label(&key, position);
        self.entries.push(Some(Entry { hash, key, value }));
        if K::KIND == 2 && position == 2 && self.prefix.live == 2 {
            // Any pair looks regular. If the third key already breaks the
            // stride, rebuild now to avoid division on future probes.
            self.compact_entries();
        }
        Ok(())
    }

    /// Preserves first-insertion position and returns owners displaced by an update.
    fn insert(&mut self, key: K, value: V) -> Result<Option<(K, V)>, Error> {
        let (hash, position) = self.locate(&key)?;
        if let Some(position) = position {
            let entry = self.entries[position].as_mut().unwrap();
            return Ok(Some((key, std::mem::replace(&mut entry.value, value))));
        }
        self.insert_absent(hash, key, value)?;
        Ok(None)
    }

    /// Insert a borrowed key and optionally replace its value on a hit. Only a
    /// new entry acquires the key. The boolean reports whether insertion occurred.
    #[inline]
    unsafe fn store_borrowed<const REPLACE: bool>(
        &mut self,
        word: Word,
        value: V,
    ) -> Result<(V, bool), Error> {
        // SAFETY: the caller roots an exact key of this table's representation.
        let key = unsafe { K::borrow(word) };
        if self.extend_prefix(&key, value)? {
            return Ok((value, true));
        }
        if let Some(position) = self
            .prefix_position(word)
            .or_else(|| self.label_position(&key))
        {
            let slot = &mut self.entries[position].as_mut().unwrap().value;
            return Ok((
                if REPLACE {
                    std::mem::replace(slot, value)
                } else {
                    *slot
                },
                false,
            ));
        }
        self.store_hashed(&key, value, |slot, value| {
            if REPLACE {
                *slot = value;
            }
        })
    }

    /// On a hit, modify the value in its original insertion position and
    /// return the old value. On a miss, insert and return `value`.
    fn store_hashed(
        &mut self,
        key: &K,
        value: V,
        modify: impl FnOnce(&mut V, V),
    ) -> Result<(V, bool), Error> {
        self.materialize_index();
        let hash = key.try_hash().map_err(TableKeyError::into_error)?;
        // Probe once when neither array needs to grow. HashTable::entry can
        // allocate, so a full table still uses the fallible insertion path.
        let position = if self.index.len() < self.index.capacity()
            && self.entries.len() < self.entries.capacity()
            && !self.needs_compaction()
        {
            let mut error = None;
            let slot = self.index.entry(
                hash,
                Self::key_matches(&self.entries, hash, key, &mut error),
                |_| unreachable!(),
            );
            if let Some(error) = error {
                return Err(error.into_error());
            }
            match slot {
                hashbrown::hash_table::Entry::Occupied(slot) => *slot.get(),
                hashbrown::hash_table::Entry::Vacant(slot) => {
                    let position = self.entries.len();
                    let key = key.clone();
                    self.prefix.locator.observe_label(&key, position);
                    self.entries.push(Some(Entry { hash, key, value }));
                    slot.insert(position);
                    return Ok((value, true));
                }
            }
        } else if let Some(position) = self
            .key_position(hash, key)
            .map_err(TableKeyError::into_error)?
        {
            position
        } else {
            self.insert_absent(hash, key.clone(), value)?;
            return Ok((value, true));
        };
        let slot = &mut self.entries[position].as_mut().unwrap().value;
        let old = *slot;
        modify(slot, value);
        Ok((old, false))
    }

    /// Transfers the removed key and value so they can drop outside the mutation.
    #[inline(always)]
    fn remove(&mut self, key: &K) -> Result<Option<Entry<K, V>>, K::Error> {
        if let Some(pos) = self.prefix_position(key.word()) {
            self.prefix.remove(key.word());
            let entry = self.entries[pos].take();
            self.compact();
            return Ok(entry);
        }
        self.remove_hashed(key)
    }

    fn remove_hashed(&mut self, key: &K) -> Result<Option<Entry<K, V>>, K::Error> {
        self.materialize_index();
        let hash = key.try_hash()?;
        let mut error = None;
        let found = self.index.find_entry(
            hash,
            Self::key_matches(&self.entries, hash, key, &mut error),
        );
        if let Some(error) = error {
            return Err(error);
        }
        let Ok(slot) = found else {
            return Ok(None);
        };
        let (position, _) = slot.remove();
        let entry = self.entries[position].take().unwrap();
        self.compact();
        Ok(Some(entry))
    }

    /// Transfer the most recently inserted resident pair without hashing its key again.
    fn pop_last(&mut self) -> Option<(OwnedWord, V)> {
        self.materialize_index();
        // A failed pop must preserve vacant slots that active cursors can see after a refill.
        if self.len() == 0 {
            return None;
        }
        self.prefix.locator.forget_labels();
        let entry = loop {
            if let Some(entry) = self.entries.pop()? {
                break entry;
            }
        };
        let position = self.entries.len();
        if position < self.prefix.end {
            self.prefix.end = position;
            self.prefix.remove(entry.key.word());
        } else {
            self.index
                .find_entry(entry.hash, |&i| i == position)
                .expect("resident dictionary entry")
                .remove();
        }
        // SAFETY: removal transfers the stored key's only table owner.
        let key = unsafe { OwnedWord::from_owned(entry.key.into_word(), WordKind::new(K::KIND)) };
        Some((key, entry.value))
    }

    #[inline]
    fn needs_compaction(&self) -> bool {
        let live = self.len();
        self.entries.len() >= 32 && self.entries.len() - live > live
    }

    #[inline]
    fn compact(&mut self) {
        if self.needs_compaction() {
            self.compact_entries();
        }
    }

    #[cold]
    fn compact_entries(&mut self) {
        self.materialize_index();
        self.prefix.locator.forget_labels();
        if K::KIND == 2
            && self.index.is_empty()
            && let Locator::Direct(positions) = &mut self.prefix.locator
            && self.prefix.live >= positions.len() / 4
        {
            // The direct index covers every survivor. Keep its allocation and
            // translate positions to their compacted insertion order.
            let size = positions.len();
            for (pos, entry) in self.entries.iter().flatten().enumerate() {
                positions[residue(entry.key.word(), size)] = pos as u32;
            }
            self.prefix.end = self.prefix.live;
        } else if K::KIND == 2 && !matches!(self.prefix.locator, Locator::Disabled) {
            let keys = self.entries.iter().flatten().map(|entry| entry.key.word());
            let prefix = Prefix::compacted(keys, self.len());
            // Only old prefix survivors that join the tail need hashing.
            // If the larger index won't fit, leave slots and cursors alone.
            if self.prefix.live > prefix.live {
                let extra = self.prefix.live - prefix.live;
                let entries = &mut self.entries;
                if self
                    .index
                    .try_reserve(extra, |&i| entries[i].as_ref().unwrap().hash)
                    .is_err()
                {
                    return;
                }
                for entry in entries[..self.prefix.end]
                    .iter_mut()
                    .flatten()
                    .skip(prefix.live)
                {
                    entry.hash = entry.key.try_hash().ok().expect("immediate integer hash");
                }
            }
            self.prefix = prefix;
        }
        // Each cursor points just past the last entry it examined. After
        // compaction only the occupied slots in that prefix remain before it.
        match &mut self.cursors {
            Cursors::Iterators(iterators) => iterators.positions.retain(|iterator| {
                let Some(position) = iterator.upgrade() else {
                    return false;
                };
                // After clear, a cursor can still be past the end of a smaller
                // replacement table. Remove only vacant slots before its index.
                let original = position.get();
                let prefix = original.min(self.entries.len());
                position.set(original - prefix + self.entries[..prefix].iter().flatten().count());
                true
            }),
            // Eviction leaves only empty slots before the private cache cursor.
            Cursors::Oldest(position) => *position = 0,
        }
        self.entries.retain(Option::is_some);
        // Clearing a nonempty index writes every bucket's control byte. After
        // a large deletion, repeated small compactions must not pay that peak
        // cost. Count physical buckets since capacity() excludes tombstones.
        let buckets = self.index.num_buckets();
        let live = self.entries.len() - self.prefix.end;
        if buckets > 64 && live < buckets / 8 {
            // Leave room for regrowth. If shrinking fails, the original index
            // still fits every surviving entry after clear().
            let mut smaller = HashTable::new();
            if smaller.try_reserve(2 * live, |_| unreachable!()).is_ok() {
                self.index = smaller;
            }
        }
        self.index.clear();
        self.rebuild_index();
    }

    /// All tail slots are occupied and the cleared index has room for them.
    fn rebuild_index(&mut self) {
        let entries = &self.entries;
        for (position, entry) in entries.iter().enumerate().skip(self.prefix.end) {
            self.index
                .insert_unique(entry.as_ref().unwrap().hash, position, |&i| {
                    entries[i].as_ref().unwrap().hash
                });
        }
    }

    /// Entries outside an integer prefix already have immutable key hashes.
    fn copy_keys(&self, result: &mut Table<K, ()>) -> Result<(), Error> {
        let additional = self.len().saturating_sub(result.len());
        if K::KIND == 2 {
            result
                .entries
                .try_reserve(additional)
                .map_err(|_| Error::allocation())?;
            // A fresh set inherits unique keys. Build its locator once at
            // the final size, ignoring any deleted source slots.
            if additional >= 16 && result.entries.is_empty() {
                let keys = self.entries.iter().flatten().map(|e| e.key.word());
                let prefix = self
                    .prefix
                    .copy_dense(additional)
                    .unwrap_or_else(|| Prefix::compacted(keys, additional));
                if prefix.live == additional {
                    for entry in self.entries.iter().flatten() {
                        result.entries.push(Some(Entry {
                            hash: 0,
                            key: entry.key.clone(),
                            value: (),
                        }));
                    }
                    result.prefix = prefix;
                    return Ok(());
                }
            }
        } else {
            result.reserve(additional)?;
        }
        for entry in self.entries.iter().flatten() {
            let (hash, position) = if K::KIND == 2 && entry.hash == 0 {
                result.locate(&entry.key)?
            } else {
                if result.prefix_position(entry.key.word()).is_some() {
                    continue;
                }
                let pos = result
                    .key_position(entry.hash, &entry.key)
                    .map_err(TableKeyError::into_error)?;
                (entry.hash, pos)
            };
            if position.is_none() {
                result.insert_absent(hash, entry.key.clone(), ())?;
            }
        }
        Ok(())
    }

    fn iterator_position(&mut self) -> Rc<Cell<usize>> {
        let Cursors::Iterators(iterators) = &mut self.cursors else {
            unreachable!("function cache tables are private");
        };
        // Charge each scan to the registrations since the previous one.
        // Compaction can also drop stale positions between scans.
        if iterators.until_prune == 0 {
            iterators
                .positions
                .retain(|iterator| iterator.strong_count() != 0);
            iterators.until_prune = iterators.positions.len().max(1);
        }
        iterators.until_prune -= 1;
        let position = Rc::new(Cell::new(0));
        iterators.positions.push(Rc::downgrade(&position));
        position
    }

    fn eviction_key(&mut self) -> OwnedWord {
        let start = match &self.cursors {
            Cursors::Iterators(iterators) => {
                debug_assert!(iterators.positions.is_empty());
                0
            }
            Cursors::Oldest(position) => *position,
        };
        let (next, key, _) = self.next(start).expect("nonempty bounded cache");
        self.cursors = Cursors::Oldest(next);
        key
    }

    unsafe fn lookup(&self, word: Word) -> Option<&Entry<K, V>>
    where
        K: InfallibleKey,
    {
        if let Some(pos) = self.prefix_position(word) {
            return self.entries[pos].as_ref();
        }
        if K::KIND == 2 && self.index.is_empty() {
            return None;
        }
        // SAFETY: the caller roots this table's exact key representation.
        let key = unsafe { K::borrow(word) };
        self.position(key.table_hash(), &*key)
            .map(|position| self.entries[position].as_ref().unwrap())
    }

    /// Promote a cache hit without dropping or reacquiring its key and value.
    /// Reserve before moving the entry so allocation failure preserves its order.
    unsafe fn promote(&mut self, word: Word) -> Result<bool, Error> {
        self.materialize_index();
        debug_assert_eq!(self.prefix.end, 0, "bounded caches use only the hash index");
        // SAFETY: the caller roots a word of this table's key kind.
        let key = unsafe { K::borrow(word) };
        let hash = key.try_hash().map_err(TableKeyError::into_error)?;
        let mut error = None;
        let found = self.index.find_mut(
            hash,
            Self::key_matches(&self.entries, hash, &key, &mut error),
        );
        if let Some(error) = error {
            return Err(error.into_error());
        }
        let Some(slot) = found else {
            return Ok(false);
        };
        if *slot + 1 != self.entries.len() {
            self.prefix.locator.forget_labels();
            self.entries
                .try_reserve(1)
                .map_err(|_| Error::allocation())?;
            let entry = self.entries[*slot].take();
            *slot = self.entries.len();
            self.entries.push(entry);
            self.compact();
        }
        Ok(true)
    }

    fn next(&self, position: usize) -> Option<(usize, OwnedWord, V)> {
        self.entries
            .iter()
            .enumerate()
            .skip(position)
            .find_map(|(position, entry)| {
                entry.as_ref().map(|entry| {
                    let word = entry.key.clone().into_word();
                    // SAFETY: cloning acquired one owner of this exact key kind.
                    let key = unsafe { OwnedWord::from_owned(word, WordKind::new(K::KIND)) };
                    (position + 1, key, entry.value)
                })
            })
    }
}

impl<K: ScalarKey> Table<K, Word> {
    /// Hash a subscription once, including when the sealed list factory inserts.
    /// The table and the returned expression each acquire their own list owner.
    unsafe fn subscript(
        &mut self,
        word: Word,
        kind: WordKind,
        missing: Missing,
    ) -> Result<Option<OwnedWord>, Error> {
        // SAFETY: the incoming key remains rooted for this whole operation.
        let key = unsafe { K::borrow(word) };
        let (hash, position) = self.locate(&key)?;
        if let Some(position) = position {
            let value = self.entries[position].as_ref().unwrap().value;
            // SAFETY: the table roots the stored value of the declared kind.
            return Ok(Some(unsafe { kind.acquire(value) }));
        }
        let value = match missing {
            Missing::Raise | Missing::NoFactory => return Ok(None),
            Missing::Zero => {
                // SAFETY: a Counter has exact integer values. Zero is immediate.
                return Ok(Some(unsafe { kind.acquire(Int::small(0).unwrap().0) }));
            }
            Missing::List(element) => default_list(element),
            Missing::Tuple => super::records::tuples::tuple_from_words(std::iter::empty())?,
        };
        debug_assert_eq!(value.kind, kind);
        self.insert_absent(hash, (*key).clone(), value.word)?;
        // SAFETY: the table now roots the published value.
        Ok(Some(unsafe { kind.acquire(value.into_word()) }))
    }
}

/// Allocate the list factory's result before transferring any owner to a table.
fn default_list(element: WordKind) -> OwnedWord {
    let (word, kind) = if element.raw() == 2 {
        (crate::imre_list_new() as Word, 4)
    } else {
        (super::imre_seq_new(element.raw()) as Word, 5)
    };
    // SAFETY: both constructors return a fresh strong owner of the selected kind.
    unsafe { OwnedWord::from_owned(word, WordKind::new(kind)) }
}

enum Tables<V> {
    Int(Table<IntKey, V>),
    NullableBytes(Table<Option<crate::BytesOwner>, V>),
    NullableStr(Table<Option<StrOwner>, V>),
    NullableInt(Table<Option<IntKey>, V>),
    Enum(Table<Word, V>),
    Str(Table<StrOwner, V>),
    Object(Table<ObjectKey, V>),
    Bytes(Table<crate::BytesOwner, V>),
    Tuple(Table<TupleKey, V>),
}

macro_rules! table {
    ($self:expr, $table:ident => $body:expr) => {
        match $self {
            Tables::Int($table) => $body,
            Tables::NullableBytes($table) => $body,
            Tables::NullableStr($table) => $body,
            Tables::NullableInt($table) => $body,
            Tables::Enum($table) => $body,
            Tables::Str($table) => $body,
            Tables::Object($table) => $body,
            Tables::Bytes($table) => $body,
            Tables::Tuple($table) => $body,
        }
    };
}

mod accumulate;

impl<V: Copy> Tables<V> {
    fn try_for_each(
        &self,
        mut visit: impl FnMut(Word, V) -> Result<(), Error>,
    ) -> Result<(), Error> {
        table!(self, table => table.entries.iter().flatten().try_for_each(|entry| visit(entry.key.word(), entry.value)))
    }

    /// Visits borrowed key/value words in insertion order without acquiring keys.
    /// The predicate may inspect other immutable acyclic containers, not mutate
    /// this table or retain a storage reference after the visit.
    fn all(&self, mut predicate: impl FnMut(Word, V) -> bool) -> bool {
        table!(self, table => {
            table.entries.iter().flatten().all(|entry| predicate(entry.key.word(), entry.value))
        })
    }

    fn new(kind: u32) -> Self {
        match kind {
            2 => Self::Int(Table::new()),
            Option::<crate::BytesOwner>::KIND => Self::NullableBytes(Table::new()),
            Option::<StrOwner>::KIND => Self::NullableStr(Table::new()),
            Option::<IntKey>::KIND => Self::NullableInt(Table::new()),
            10 => Self::Enum(Table::new()),
            3 => Self::Str(Table::new()),
            5 => Self::Object(Table::new()),
            6 => Self::Tuple(Table::new()),
            8 => Self::Bytes(Table::new()),
            _ => fail("SystemError", "unsupported immutable mapping key kind"),
        }
    }
    fn key_kind(&self) -> u32 {
        match self {
            Self::Int(_) => 2,
            Self::NullableBytes(_) => Option::<crate::BytesOwner>::KIND,
            Self::NullableStr(_) => Option::<StrOwner>::KIND,
            Self::NullableInt(_) => Option::<IntKey>::KIND,
            Self::Enum(_) => 10,
            Self::Str(_) => 3,
            Self::Object(_) => 5,
            Self::Bytes(_) => 8,
            Self::Tuple(_) => 6,
        }
    }
    /// Preserve live cursor positions when clear replaces a backing table.
    /// An order-tracking dictionary starts the new table at its first slot.
    fn transfer_iterators(&mut self, empty: &mut Self) {
        let cursors = table!(self, table => {
            std::mem::replace(&mut table.cursors, Cursors::Iterators(Iterators::default()))
        });
        if matches!(cursors, Cursors::Iterators(_)) {
            table!(empty, table => table.cursors = cursors);
        }
    }
    fn copy_keys(&self, result: &mut Tables<()>) -> Result<(), Error> {
        match (self, result) {
            (Self::Int(table), Tables::Int(result)) => table.copy_keys(result),
            (Self::NullableBytes(table), Tables::NullableBytes(result)) => table.copy_keys(result),
            (Self::NullableStr(table), Tables::NullableStr(result)) => table.copy_keys(result),
            (Self::NullableInt(table), Tables::NullableInt(result)) => table.copy_keys(result),
            (Self::Enum(table), Tables::Enum(result)) => table.copy_keys(result),
            (Self::Str(table), Tables::Str(result)) => table.copy_keys(result),
            (Self::Object(table), Tables::Object(result)) => table.copy_keys(result),
            (Self::Bytes(table), Tables::Bytes(result)) => table.copy_keys(result),
            (Self::Tuple(table), Tables::Tuple(result)) => table.copy_keys(result),
            _ => unreachable!("key union requires the same key kind"),
        }
    }
    fn len(&self) -> usize {
        table!(self, table => table.len())
    }
    /// Compare live keys in insertion order, ignoring holes left by deletions.
    fn same_key_order(&self, other: &Self) -> Result<bool, Error> {
        fn same<K: ScalarKey, V: Copy>(a: &Table<K, V>, b: &Table<K, V>) -> Result<bool, Error> {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (left, right) in a.entries.iter().flatten().zip(b.entries.iter().flatten()) {
                if !left
                    .key
                    .try_eq(&right.key)
                    .map_err(TableKeyError::into_error)?
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => same(a, b),
            (Self::NullableBytes(a), Self::NullableBytes(b)) => same(a, b),
            (Self::NullableStr(a), Self::NullableStr(b)) => same(a, b),
            (Self::NullableInt(a), Self::NullableInt(b)) => same(a, b),
            (Self::Enum(a), Self::Enum(b)) => same(a, b),
            (Self::Str(a), Self::Str(b)) => same(a, b),
            (Self::Object(a), Self::Object(b)) => same(a, b),
            (Self::Bytes(a), Self::Bytes(b)) => same(a, b),
            (Self::Tuple(a), Self::Tuple(b)) => same(a, b),
            _ => Ok(false),
        }
    }
    #[cfg(test)]
    fn entry_count(&self) -> usize {
        table!(self, table => table.entries.len())
    }
    fn iterator_position(&mut self) -> Rc<Cell<usize>> {
        table!(self, table => table.iterator_position())
    }
    unsafe fn try_lookup(&self, word: Word) -> Result<Option<V>, Error> {
        unsafe fn find<K: ScalarKey, V: Copy>(
            table: &Table<K, V>,
            word: Word,
        ) -> Result<Option<V>, Error> {
            // SAFETY: the caller roots the exact key kind of the dispatched table.
            let key = unsafe { K::borrow(word) };
            let (_, position) = table.locate(&key)?;
            Ok(position.map(|index| table.entries[index].as_ref().unwrap().value))
        }
        // SAFETY: each table borrows its exact rooted key kind.
        unsafe {
            if let Self::Str(table) = self
                && let Locator::Numbered(labels) = &table.prefix.locator
                && labels.covers(table.entries.len())
            {
                let key = StrOwner::borrow(word);
                return Ok(labels
                    .position(&key)
                    .and_then(|i| table.entries.get(i)?.as_ref())
                    .map(|entry| entry.value));
            }
            if let Some(value) = self.recent_string(word) {
                return Ok(Some(value));
            }
            table!(self, table => find(table, word))
        }
    }

    /// Streamed records often refer back to numbered or recent keys. Probe
    /// live entries so no cached owners or mutation bookkeeping are needed.
    #[inline]
    unsafe fn recent_string(&self, word: Word) -> Option<V> {
        if let Self::Str(table) = self {
            // SAFETY: this dispatch proves the rooted word is an exact string.
            let key = unsafe { StrOwner::borrow(word) };
            if let Some(i) = numbered_position(&table.entries, &key) {
                return Some(table.entries[i].as_ref().unwrap().value);
            }
            if key.len() <= 16 {
                for entry in table.entries.iter().rev().take(2).flatten() {
                    if entry.key.same_key(&key) {
                        return Some(entry.value);
                    }
                }
            }
        }
        None
    }
    unsafe fn lookup(&self, word: Word) -> Option<V> {
        // SAFETY: the caller roots the key for this table.
        unsafe { self.try_lookup(word) }.unwrap_or_else(|error| error.returning(None))
    }
    fn insert(&mut self, key: OwnedWord, value: V) -> Result<Option<(OwnedWord, V)>, Error> {
        fn insert<K: ScalarKey, V: Copy>(
            table: &mut Table<K, V>,
            key: OwnedWord,
            value: V,
        ) -> Result<Option<(OwnedWord, V)>, Error> {
            assert_eq!(key.kind.raw(), K::KIND);
            // SAFETY: the key temporary transfers one exact typed owner.
            let key = unsafe { K::from_owned(key.into_word()) };
            Ok(table.insert(key, value)?.map(|(key, value)| {
                // SAFETY: insert transfers the unused incoming key reference.
                (
                    unsafe { OwnedWord::from_owned(key.into_word(), WordKind::new(K::KIND)) },
                    value,
                )
            }))
        }
        table!(self, table => insert(table, key, value))
    }
    unsafe fn remove(&mut self, word: Word) -> Result<Option<(OwnedWord, V)>, Error> {
        unsafe fn remove<K: ScalarKey, V: Copy>(
            table: &mut Table<K, V>,
            word: Word,
        ) -> Result<Option<(OwnedWord, V)>, Error> {
            // SAFETY: the caller roots an exact key of this table's kind.
            let key = unsafe { K::borrow(word) };
            Ok(table
                .remove(&key)
                .map_err(TableKeyError::into_error)?
                .map(|entry| {
                    // SAFETY: the table transferred the stored key owner.
                    unsafe {
                        (
                            OwnedWord::from_owned(entry.key.into_word(), WordKind::new(K::KIND)),
                            entry.value,
                        )
                    }
                }))
        }
        // SAFETY: dispatch preserves the exact key kind.
        table!(self, table => unsafe { remove(table, word) })
    }
    fn next(&self, position: usize) -> Option<(usize, OwnedWord, V)> {
        table!(self, table => table.next(position))
    }
}

/// Borrowed canonical integer words, with zero denoting a missing ASCII key.
/// Each count fits in one byte because there are only 128 slots.
struct AsciiIntCache {
    values: [Word; 128],
    heap_values: u8,
    wide_immediates: u8,
}

impl AsciiIntCache {
    fn new() -> Self {
        Self {
            values: [0; 128],
            heap_values: 0,
            wide_immediates: 0,
        }
    }

    /// Copy tagged ASCII lookups into a disjoint output span, returning whether
    /// every key was present. Take the table pointer once for the whole loop.
    ///
    /// # Safety
    /// Every input byte is ASCII and every present table value is a small integer.
    #[inline(never)]
    unsafe fn copy_small_ascii(
        &self,
        text: &[u8],
        output: &mut [std::mem::MaybeUninit<Int>],
    ) -> bool {
        #[cfg(target_arch = "x86_64")]
        let (start, mut present) =
            ascii_gather::copy_prefix(&self.values, text, output).unwrap_or((0, 1));
        #[cfg(not(target_arch = "x86_64"))]
        let (start, mut present) = (0, 1);
        for (&character, slot) in text[start..].iter().zip(&mut output[start..]) {
            // SAFETY: the caller proved that character indexes the ASCII table.
            let word = unsafe { *self.values.get_unchecked(usize::from(character)) };
            present &= word;
            slot.write(Int(word | 1));
        }
        present != 0
    }

    /// Keep both bulk-copy proofs current across inserts, replacements, and deletions.
    fn set(&mut self, character: u8, word: Word) {
        fn wide_immediate(word: Word) -> u8 {
            u8::from(word & 1 != 0 && i32::try_from((word as i64) >> 1).is_err())
        }
        let old = std::mem::replace(&mut self.values[usize::from(character)], word);
        self.heap_values -= u8::from(old != 0 && old & 1 == 0);
        self.heap_values += u8::from(word != 0 && word & 1 == 0);
        self.wide_immediates -= wide_immediate(old);
        self.wide_immediates += wide_immediate(word);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Missing {
    Raise,
    NoFactory,
    List(WordKind),
    Tuple,
    Zero,
}

pub(super) trait ReleaseEntries {
    fn needs_queue(&self) -> bool;
    fn release_next(&mut self, next: &mut usize) -> bool;
}

/// Keeps the existing allocation available for incremental destruction.
pub(super) struct TableOwner<T: ReleaseEntries + 'static>(Option<Box<T>>);

impl<T: ReleaseEntries + 'static> TableOwner<T> {
    pub(super) fn new(table: T) -> Self {
        Self(Some(Box::new(table)))
    }

    pub(super) fn try_new(table: T) -> Result<Self, Error> {
        let table = crate::fallible_box::try_box(table).map_err(|_| Error::allocation())?;
        Ok(Self(Some(table)))
    }
}

impl<T: ReleaseEntries + 'static> std::ops::Deref for TableOwner<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_deref().expect("table present until drop")
    }
}

impl<T: ReleaseEntries + 'static> std::ops::DerefMut for TableOwner<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_deref_mut().expect("table present until drop")
    }
}

impl<T: ReleaseEntries + 'static> Drop for TableOwner<T> {
    fn drop(&mut self) {
        let table = self.0.take().expect("table present until drop");
        if table.needs_queue() {
            super::records::release_table(table);
        }
    }
}

pub(super) struct Mapping {
    tables: Tables<Word>,
    value_kind: WordKind,
    /// Only subscription consults this policy; membership and get inspect stored keys.
    missing: Missing,
    /// An OrderedDict iterator detects key changes even if its size is restored.
    order_version: Option<usize>,
    /// Present only after a string-to-integer gather. Words borrow current table
    /// values; ASCII mutation updates the corresponding slot before old owners drop.
    ascii_int: Option<Box<AsciiIntCache>>,
}
pub(super) struct Set {
    tables: Tables<()>,
    frozen: bool,
    ascii_characters: Option<Box<[bool; 128]>>,
    word_hits: Option<Box<[u64; 1024]>>,
    /// A string key sets the bit for its UTF-8 byte length modulo 64.
    /// Removal may leave a bit set, so hits still use the ordinary table.
    string_lengths: u64,
}

impl Mapping {
    /// The cycle pass visits only values of compiler-approved dictionaries.
    /// This traversal borrows immutable words and never calls Python.
    pub(super) fn trace_values(&self, mut visit: impl FnMut(WordKind, usize) -> bool) -> bool {
        self.tables.all(|_, word| visit(self.value_kind, word))
    }

    pub(super) fn recursive_repr(&self) -> &'static str {
        if self.order_version.is_some() {
            return "...";
        }
        match self.missing {
            Missing::List(_) => "defaultdict(<class 'list'>, {...})",
            Missing::Tuple => "defaultdict(<class 'tuple'>, {...})",
            Missing::NoFactory => "defaultdict(None, {...})",
            _ => "{...}",
        }
    }

    /// Render an unquoted attribute label and borrow its value from the rooted dictionary.
    pub(super) fn namespace_repr_entry(
        &self,
        output: &mut super::values::ReprWriter<'_>,
        position: usize,
    ) -> Result<Option<(usize, Word, WordKind)>, std::fmt::Error> {
        use std::fmt::Write as _;
        if position == 0 {
            output.write_str("namespace(")?;
        }
        let mut cursor = position;
        while let Some((next, key, value)) = self.tables.next(cursor) {
            cursor = next;
            // SAFETY: namespace constructors only accept exact string keys.
            let label = unsafe { (&*(key.word as *const Str)).as_str() };
            if label.is_empty() {
                continue;
            }
            if position != 0 {
                output.write_str(", ")?;
            }
            output.write_str(label)?;
            output.write_char('=')?;
            return Ok(Some((next, value, self.value_kind)));
        }
        output.write_char(')')?;
        Ok(None)
    }

    /// Copies entries in insertion order, retains immutable keys, and lets the
    /// caller choose whether each value is shared or copied through a memo.
    pub(super) fn copy_values(
        &self,
        mut value_copy: impl FnMut(OwnedWord) -> Result<OwnedWord, Error>,
    ) -> Result<Self, Error> {
        let mut copy = Self::new(self.tables.key_kind(), self.value_kind.raw());
        copy.missing = self.missing;
        let mut position = 0;
        while let Some((next, key, value)) = self.tables.next(position) {
            // SAFETY: the source mapping roots this value of the exact kind.
            let value = value_copy(unsafe { self.value_kind.acquire(value) })?;
            copy.insert(key, value)?;
            position = next;
        }
        copy.order_version = self.order_version.map(|_| 0);
        Ok(copy)
    }

    /// Borrows entries in Python insertion order. The caller must keep the
    /// enclosing storage borrow live and cannot mutate or invoke user code.
    pub(super) fn string_entries(&self) -> impl Iterator<Item = (&Str, Word)> {
        let Tables::Str(table) = &self.tables else {
            fail("SystemError", "expected a string-key dictionary");
        };
        table
            .entries
            .iter()
            .flatten()
            .map(|entry| (&*entry.key, entry.value))
    }

    /// Keeps exact field owners alive after a string-key dictionary borrow ends.
    pub(super) fn owned_string_entries(&self) -> Vec<(String, OwnedWord)> {
        self.string_entries()
            .map(|(key, word)| {
                // SAFETY: the dictionary owns this value under its homogeneous descriptor.
                (key.to_string(), unsafe { self.value_kind.acquire(word) })
            })
            .collect()
    }

    /// A numeric-key dictionary cannot match a string placeholder.
    pub(super) fn logging_key(&self, key: &Str) -> Option<OwnedWord> {
        let Tables::Str(table) = &self.tables else {
            return None;
        };
        // Logging can pass a stack string. Only native owners may cache hashes.
        let index = table.position(string_hash(key), key)?;
        let word = table.entries[index].as_ref().unwrap().value;
        // SAFETY: the table owns this value under its homogeneous descriptor.
        Some(unsafe { self.value_kind.acquire(word) })
    }

    /// Look up an integer through an object view without reading a string-key
    /// table as a tagged integer. The result retains its exact value descriptor.
    pub(super) fn integer_word(&self, key: &Int) -> Option<OwnedWord> {
        let Tables::Int(table) = &self.tables else {
            return None;
        };
        // SAFETY: the caller roots an exact integer; the table owns the value.
        unsafe {
            table
                .lookup(key.0)
                .map(|entry| self.value_kind.acquire(entry.value))
        }
    }

    /// Subscribe with a dynamically represented key, preserving the mapping's missing-key policy.
    pub(super) fn subscript_value(&mut self, key: &OwnedWord) -> Result<Option<OwnedWord>, Error> {
        if key.kind.raw() != self.tables.key_kind() {
            return Ok(matches!(self.missing, Missing::Zero).then(|| {
                // SAFETY: a Counter has integer values and zero is immediate.
                unsafe { self.value_kind.acquire(Int::small(0).unwrap().0) }
            }));
        }
        // SAFETY: the rooted key matches the table's exact representation.
        unsafe { self.subscript(key.word) }
    }

    /// The caller roots a key with this table's exact representation.
    unsafe fn subscript(&mut self, key: Word) -> Result<Option<OwnedWord>, Error> {
        // SAFETY: the table owns its values and only a sealed list factory can run.
        unsafe {
            table!(&mut self.tables, table => table.subscript(key, self.value_kind, self.missing))
        }
    }

    pub(super) fn integer_entries(&self) -> impl Iterator<Item = (&Int, Word)> {
        let Tables::Int(table) = &self.tables else {
            fail("SystemError", "expected an integer-key dictionary");
        };
        table
            .entries
            .iter()
            .flatten()
            .map(|entry| (&entry.key.0, entry.value))
    }

    /// A character ordinal probes only an exact integer-key table. Returned words
    /// borrow this immutable mapping; string, bytes, and tuple keys never match.
    pub(super) fn translation_entry(&self, ch: char) -> Option<(WordKind, Word)> {
        let Tables::Int(table) = &self.tables else {
            return None;
        };
        let ordinal = i64::from(u32::from(ch));
        if table.entries.len() <= 4 {
            return table
                .entries
                .iter()
                .flatten()
                .find(|entry| entry.key.0.to_i64() == Some(ordinal))
                .map(|entry| (self.value_kind, entry.value));
        }
        let key = Int::small(ordinal).unwrap().into_raw();
        // SAFETY: every Unicode ordinal is a tagged immediate of this table's key type.
        unsafe { table.lookup(key) }.map(|entry| (self.value_kind, entry.value))
    }

    /// Transfers two exact owners only for a new key. Duplicate inputs are
    /// dropped together, preserving existing entries during strict decoding.
    pub(super) fn insert_unique(
        &mut self,
        key: OwnedWord,
        value: OwnedWord,
    ) -> Result<bool, Error> {
        assert_eq!(key.kind.raw(), self.tables.key_kind());
        assert_eq!(value.kind, self.value_kind);
        // SAFETY: the temporary key roots this table's exact immutable key kind.
        if unsafe { self.tables.try_lookup(key.word) }?.is_some() {
            return Ok(false);
        }
        let displaced = self.insert(key, value)?;
        debug_assert!(displaced.is_none());
        Ok(true)
    }

    /// Transfer the value and publish its cache slot only after the table owns it.
    fn insert(
        &mut self,
        key: OwnedWord,
        value: OwnedWord,
    ) -> Result<Option<(OwnedWord, OwnedWord)>, Error> {
        let key_word = key.word;
        let old = self.tables.insert(key, value.word)?;
        if old.is_none() {
            self.keys_changed();
        }
        let word = value.into_word();
        // SAFETY: the table or the displaced pair roots the key. The table owns
        // the new value, and each displaced word transfers its stored owner.
        unsafe {
            self.update_ascii_int(key_word, word);
            Ok(old.map(|(key, word)| (key, OwnedWord::from_owned(word, self.value_kind))))
        }
    }

    fn keys_changed(&mut self) {
        if let Some(version) = &mut self.order_version {
            *version = version.wrapping_add(1);
        }
    }

    /// Retains exact string entries in insertion order while preparing a process launch.
    /// No borrowed table storage or language owner crosses the fork boundary.
    pub(super) fn string_pairs(&self) -> Result<StringPairs, Error> {
        if self.tables.key_kind() != 3 || self.value_kind.raw() != 3 {
            fail("SystemError", "expected a string-to-string dictionary");
        }
        let mut pairs = Vec::new();
        pairs
            .try_reserve_exact(self.tables.len())
            .map_err(|_| Error::allocation())?;
        self.tables.all(|key, value| {
            // SAFETY: the checked exact dictionary roots both immutable strings.
            unsafe {
                pairs.push((
                    crate::StrOwner::acquire_word(key),
                    crate::StrOwner::acquire_word(value),
                ));
            }
            true
        });
        Ok(pairs)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tables.len() == 0
    }

    /// A typed dict of None can initialize a mutable document's removal values.
    pub(super) fn document_null_keys(&self) -> Vec<StrOwner> {
        assert_eq!((self.tables.key_kind(), self.value_kind.raw()), (3, 0));
        let mut keys = Vec::with_capacity(self.tables.len());
        self.tables.all(|key, _| {
            // SAFETY: the mapping holds a strong reference to each exact string key.
            keys.push(unsafe { crate::StrOwner::acquire_word(key) });
            true
        });
        keys
    }

    /// Borrowed document entries stay rooted by the unmodified mapping.
    pub(super) fn document_entries(&self) -> impl Iterator<Item = (&Str, Word)> + '_ {
        assert_eq!(self.value_kind.raw(), 5);
        let Tables::Str(table) = &self.tables else {
            unreachable!("expected a string-keyed document");
        };
        table
            .entries
            .iter()
            .flatten()
            .map(|entry| (entry.key.as_ref(), entry.value))
    }

    pub(super) fn document_pairs(&self) -> Vec<(StrOwner, crate::ObjectOwner)> {
        assert_eq!((self.tables.key_kind(), self.value_kind.raw()), (3, 5));
        let mut pairs = Vec::with_capacity(self.tables.len());
        self.tables.all(|key, value| {
            // SAFETY: the exact native mapping roots each typed key and value.
            pairs.push(unsafe {
                (
                    crate::StrOwner::acquire_word(key),
                    crate::ObjectOwner::acquire_word(value),
                )
            });
            true
        });
        pairs
    }

    /// Compares the counts at every key in the union, including keys stored with
    /// negative counts on only one side. Missing counts are zero.
    ///
    /// # Safety
    /// Both mappings are rooted Counters with exact integer values.
    unsafe fn counter_counts_all(&self, other: &Self, mut check: impl FnMut(i32) -> bool) -> bool {
        let shared_kind = self.tables.key_kind() == other.tables.key_kind();
        let zero = Int::small(0).unwrap().0;
        // SAFETY: equal table kinds share a key representation, and both tables
        // root their borrowed keys and counts throughout these immutable visits.
        unsafe {
            self.tables.all(|key, left| {
                let right = if shared_kind {
                    other.tables.lookup(key)
                } else {
                    None
                };
                check(crate::imre_int_compare(left, right.unwrap_or(zero)))
            }) && other.tables.all(|key, right| {
                (shared_kind && self.tables.lookup(key).is_some())
                    || check(crate::imre_int_compare(zero, right))
            })
        }
    }

    /// # Safety
    /// Both tables and all values are rooted and immutable for this traversal.
    pub(super) unsafe fn compare_entry(
        &self,
        other: &Self,
        position: usize,
    ) -> super::values::Comparison {
        use super::values::Comparison;
        if self.missing == Missing::Zero && other.missing == Missing::Zero {
            // Counts of absent keys are zero in either direction, including
            // for another Counter nested in a record or in a sequence.
            // SAFETY: the missing-value policy identifies two exact Counters.
            return Comparison::Done(unsafe { self.counter_counts_all(other, |order| order == 0) });
        }
        if self.tables.key_kind() != other.tables.key_kind()
            || self.value_kind != other.value_kind
            || self.tables.len() != other.tables.len()
        {
            return Comparison::Done(false);
        }
        if position == 0 && self.order_version.is_some() && other.order_version.is_some() {
            match self.tables.same_key_order(&other.tables) {
                Ok(true) => {}
                Ok(false) => return Comparison::Done(false),
                Err(error) => return Comparison::Error(error),
            }
        }
        let Some((next, key, left)) = self.tables.next(position) else {
            return Comparison::Done(true);
        };
        // SAFETY: table kinds match and both tables retain their entries.
        match unsafe { other.tables.try_lookup(key.word) } {
            Ok(Some(right)) => Comparison::Child {
                left,
                right,
                kind: self.value_kind,
                resume: Some(next),
            },
            Ok(None) => Comparison::Done(false),
            Err(error) => Comparison::Error(error),
        }
    }

    /// Copies the next entry while the original table roots both words.
    pub(super) fn repr_entry(
        &self,
        output: &mut super::values::ReprWriter<'_>,
        position: usize,
    ) -> Result<Option<super::values::ReprEntry>, fmt::Error> {
        if self.missing == Missing::Zero {
            self.write_counter_repr(output)?;
            return Ok(None);
        }
        if position == 0 {
            if self.order_version.is_some() {
                output.write_str("OrderedDict(")?;
                if self.tables.len() == 0 {
                    output.write_char(')')?;
                    return Ok(None);
                }
            }
            match self.missing {
                Missing::List(_) => output.write_str("defaultdict(<class 'list'>, ")?,
                Missing::Tuple => output.write_str("defaultdict(<class 'tuple'>, ")?,
                Missing::NoFactory => output.write_str("defaultdict(None, ")?,
                _ => {}
            }
            output.write_char('{')?;
        }
        let Some((next, key, value)) = self.tables.next(position) else {
            output.write_char('}')?;
            if self.order_version.is_some()
                || matches!(
                    self.missing,
                    Missing::List(_) | Missing::Tuple | Missing::NoFactory
                )
            {
                output.write_char(')')?;
            }
            return Ok(None);
        };
        if position != 0 {
            output.write_str(", ")?;
        }
        Ok(Some(super::values::ReprEntry {
            next,
            key: (key.word, key.kind),
            value: Some((value, self.value_kind)),
        }))
    }

    fn write_counter_repr(&self, output: &mut impl Write) -> fmt::Result {
        if self.tables.len() == 0 {
            return output.write_str("Counter()");
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(self.tables.len())
            .map_err(|_| fmt::Error)?;
        self.tables.all(|key, count| {
            entries.push((key, count, entries.len()));
            true
        });
        // The ordinal preserves insertion order for ties without allocating sort scratch.
        entries.sort_unstable_by(|a, b| {
            // SAFETY: the immutable table roots both exact integer counts.
            unsafe { crate::imre_int_compare(b.1, a.1) }
                .cmp(&0)
                .then_with(|| a.2.cmp(&b.2))
        });
        output.write_str("Counter({")?;
        for (index, (key, count, _)) in entries.into_iter().enumerate() {
            if index != 0 {
                output.write_str(", ")?;
            }
            // SAFETY: a Counter roots its exact integer or string keys and integer counts.
            unsafe {
                if self.tables.key_kind() == 2 {
                    super::values::write_int_repr(output, key)?;
                } else {
                    super::exceptions::write_string_repr(&*(key as *const Str), output)?;
                }
                output.write_str(": ")?;
                super::values::write_int_repr(output, count)?;
            }
        }
        output.write_str("})")
    }

    pub(super) fn new(key_kind: u32, value_kind: u32) -> Self {
        Self {
            tables: Tables::new(key_kind),
            value_kind: WordKind::new(value_kind),
            missing: Missing::Raise,
            order_version: None,
            ascii_int: None,
        }
    }

    /// Detach entries and cached values before releasing any key or value. A
    /// live cursor keeps its numeric position if the dictionary is refilled.
    fn take_contents(&mut self) -> Self {
        let mut empty = Self::new(self.tables.key_kind(), self.value_kind.raw());
        empty.missing = self.missing;
        empty.order_version = self.order_version;
        if self.tables.len() != 0 {
            empty.keys_changed();
        }
        self.tables.transfer_iterators(&mut empty.tables);
        std::mem::replace(self, empty)
    }

    /// Updates only an already-built cache. Other dictionary representations
    /// neither allocate a cache nor reinterpret their keys as strings.
    ///
    /// # Safety
    /// `key` is a rooted key of this mapping's exact kind. When the cache exists,
    /// `word` is a rooted canonical integer word, or zero after deletion.
    unsafe fn update_ascii_int(&mut self, key: Word, word: Word) {
        if let Some(cache) = &mut self.ascii_int {
            // SAFETY: only exact dict[str, int] gather creates this cache.
            let key = unsafe { &*(key as *const Str) };
            if let [character] = key.as_bytes() {
                // A one-byte valid UTF-8 string is necessarily ASCII.
                cache.set(*character, word);
            }
        }
    }
}

/// Small integer sets fit in the existing object. Only immediate keys are
/// stored inline. A cursor always promotes before registering its position.
pub(super) struct SetOwner {
    table: OnceCell<TableOwner<Set>>,
    small: [Int; 2],
    len: usize,
}

impl From<TableOwner<Set>> for SetOwner {
    fn from(table: TableOwner<Set>) -> Self {
        Self {
            table: table.into(),
            ..Self::empty_ints()
        }
    }
}

impl SetOwner {
    fn empty_ints() -> Self {
        Self {
            table: OnceCell::new(),
            small: [Int(1), Int(1)],
            len: 0,
        }
    }

    fn len(&self) -> usize {
        self.table.get().map_or(self.len, |s| s.tables.len())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn key_kind(&self) -> u32 {
        self.table.get().map_or(2, |s| s.tables.key_kind())
    }

    /// Publish the full table only after every key was copied successfully.
    pub(super) fn full(&self) -> Result<&Set, Error> {
        if let Some(table) = self.table.get() {
            return Ok(table);
        }
        let mut table = Table::new();
        for key in &self.small[..self.len] {
            table.insert(IntKey(key.clone()), ())?;
        }
        let table = TableOwner::try_new(Set::new(Tables::Int(table), false))?;
        Ok(self.table.get_or_init(|| table))
    }

    fn full_mut(&mut self) -> Result<&mut Set, Error> {
        if self.table.get().is_none() {
            self.full()?;
        }
        Ok(self.table.get_mut().unwrap())
    }

    fn insert_small(&mut self, word: Word) -> bool {
        if self.table.get().is_some() || word & 1 == 0 {
            return false;
        }
        if self.small[..self.len].iter().any(|k| k.0 == word) {
            return true;
        }
        if self.len == self.small.len() {
            return false;
        }
        self.small[self.len] = Int(word);
        self.len += 1;
        true
    }

    fn update(&mut self, source: &Self) -> Result<(), Error> {
        if let Some(source) = source.table.get() {
            let target = self.full_mut()?;
            // Even a partially completed update may add string lengths.
            target.string_lengths |= source.string_lengths;
            return source.tables.copy_keys(target.mutable_tables("update")?);
        }
        for key in &source.small[..source.len] {
            if !self.insert_small(key.0) {
                let Tables::Int(table) = self.full_mut()?.mutable_tables("update")? else {
                    unreachable!("checked integer set")
                };
                table.insert(IntKey(key.clone()), ())?;
            }
        }
        Ok(())
    }

    pub(super) fn integers(&self) -> impl Iterator<Item = &Int> {
        let full = self.table.get();
        self.small[..if full.is_none() { self.len } else { 0 }]
            .iter()
            .chain(full.into_iter().flat_map(|s| s.integers()))
    }

    /// # Safety
    /// Both sets remain rooted and immutable for the entire comparison.
    pub(super) unsafe fn equal(&self, other: &Self) -> bool {
        match (self.table.get(), other.table.get()) {
            // SAFETY: both full tables remain borrowed throughout comparison.
            (Some(a), Some(b)) => unsafe { a.equal(b) },
            // At least one side consists entirely of canonical immediate keys.
            _ => {
                self.key_kind() == other.key_kind()
                    && self.len() == other.len()
                    && self
                        .integers()
                        .all(|a| other.integers().any(|b| a.0 == b.0))
            }
        }
    }
}

impl Set {
    fn new(tables: Tables<()>, frozen: bool) -> Self {
        let string_lengths = match &tables {
            Tables::Str(keys) => keys
                .entries
                .iter()
                .flatten()
                .fold(0, |bits, entry| bits | Self::length_bit(entry.key.len())),
            _ => 0,
        };
        Self {
            tables,
            frozen,
            ascii_characters: None,
            word_hits: None,
            string_lengths,
        }
    }

    /// Equal strings have equal byte lengths, including after reducing modulo 64.
    fn length_bit(bytes: usize) -> u64 {
        1 << (bytes % u64::BITS as usize)
    }

    /// A substring can probe an exact string table without becoming an owned key.
    fn contains_str(&self, key: &str) -> bool {
        let Tables::Str(table) = &self.tables else {
            unreachable!("string membership requires string keys")
        };
        if self.string_lengths & Self::length_bit(key.len()) == 0 {
            return false;
        }
        if table.entries.len() <= 2 {
            return table
                .entries
                .iter()
                .flatten()
                .any(|entry| entry.key.as_bytes() == key.as_bytes());
        }
        table.position(string_hash(key), key).is_some()
    }

    /// Build a small string set's ASCII lookup on its first character scan.
    fn character_keys(&mut self) -> (&Table<StrOwner, ()>, Option<&[bool; 128]>) {
        let Tables::Str(keys) = &self.tables else {
            unreachable!("string set expected")
        };
        if self.ascii_characters.is_none() && keys.entries.len() <= 32 {
            let mut members = [false; 128];
            for entry in keys.entries.iter().flatten() {
                if let [byte] = entry.key.as_bytes() {
                    members[usize::from(*byte)] = true;
                }
            }
            // An allocation failure can use the ordinary string table for every key.
            self.ascii_characters = crate::fallible_box::try_box(members).ok();
        }
        (keys, self.ascii_characters.as_deref())
    }

    fn mutable_tables(&mut self, method: &str) -> Result<&mut Tables<()>, Error> {
        if self.frozen {
            return Err(Error::new(
                Kind::AttributeError,
                format!("'frozenset' object has no attribute '{method}'"),
            ));
        }
        self.ascii_characters = None;
        self.word_hits = None;
        Ok(&mut self.tables)
    }

    /// Cache recent successful probes only during bulk word scans of a large
    /// vocabulary. Packed UTF-8 is lossless and can never be all 0xff.
    /// Collisions cost a keyed table lookup and cannot produce a false hit.
    fn word_membership(&mut self) -> impl FnMut(&str) -> bool + '_ {
        let Tables::Str(table) = &self.tables else {
            unreachable!("word membership requires string keys")
        };
        if self.word_hits.is_none() && table.len() >= 1024 {
            self.word_hits = crate::fallible_box::try_box([u64::MAX; 1024]).ok();
        }
        let mut cache = self.word_hits.as_deref_mut();
        move |word| {
            if let Some(slots) = &mut cache
                && let Some(key) = packed_key(word.as_bytes())
            {
                let i = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 54) as usize;
                if slots[i] == key {
                    return true;
                }
                if table.position(HASHER.hash_one(key), word).is_some() {
                    slots[i] = key;
                    return true;
                }
                return false;
            }
            table.position(string_hash(word), word).is_some()
        }
    }

    /// Transfer exact string keys into a fresh set.
    fn string_set(
        keys: impl Iterator<Item = Result<OwnedWord, Error>>,
        frozen: bool,
    ) -> Result<crate::ObjectOwner, Error> {
        Self::collect_keys(3, keys, frozen)
    }

    fn collect_keys(
        kind: u32,
        keys: impl Iterator<Item = Result<OwnedWord, Error>>,
        frozen: bool,
    ) -> Result<crate::ObjectOwner, Error> {
        let mut tables = Tables::new(kind);
        for key in keys {
            tables.insert(key?, ())?;
        }
        let set = TableOwner::try_new(Self::new(tables, frozen))?;
        crate::ObjectOwner::try_new(Object(StorageCell::new(Storage::Set(set.into()))))
            .map_err(|_| Error::allocation())
    }

    pub(super) fn names<'a>(
        names: impl Iterator<Item = &'a str>,
        frozen: bool,
    ) -> Result<crate::ObjectOwner, Error> {
        let keys = names.map(|name| {
            let text = Str::try_new(name).map_err(|_| Error::allocation())?;
            let key = StrOwner::try_new(text).map_err(|_| Error::allocation())?;
            // SAFETY: transfer the newly owned native string to the set.
            Ok(unsafe { OwnedWord::from_owned(StrOwner::into_raw(key) as Word, WordKind::new(3)) })
        });
        Self::string_set(keys, frozen)
    }

    /// Deep-copy admission proves each set member is unchanged by deepcopy.
    pub(super) fn copy_keys(&self) -> Result<Self, Error> {
        let mut tables = Tables::new(self.tables.key_kind());
        self.tables.copy_keys(&mut tables)?;
        Ok(Self::new(tables, self.frozen))
    }

    /// Borrow these integer keys while the caller copies a child descriptor set.
    pub(super) fn integers(&self) -> impl Iterator<Item = &Int> {
        let Tables::Int(table) = &self.tables else {
            fail("SystemError", "expected a native integer set");
        };
        table.entries.iter().flatten().map(|entry| &entry.key.0)
    }

    /// # Safety
    /// Both sets remain rooted and immutable for the entire comparison.
    pub(super) unsafe fn equal(&self, other: &Self) -> bool {
        self.tables.key_kind() == other.tables.key_kind()
            && self.tables.len() == other.tables.len()
            && self.tables.all(|key, ()| {
                // SAFETY: matching table kinds borrow this rooted scalar key.
                unsafe { other.tables.lookup(key).is_some() }
            })
    }

    /// Copies the next key while the original set roots it.
    pub(super) fn repr_entry(
        &self,
        output: &mut super::values::ReprWriter<'_>,
        position: usize,
    ) -> Result<Option<super::values::ReprEntry>, std::fmt::Error> {
        use std::fmt::Write as _;
        if position == 0 {
            if self.tables.len() == 0 {
                output.write_str(if self.frozen { "frozenset()" } else { "set()" })?;
                return Ok(None);
            }
            if self.frozen {
                output.write_str("frozenset(")?;
            }
            output.write_char('{')?;
        }
        let Some((next, key, ())) = self.tables.next(position) else {
            output.write_str(if self.frozen { "})" } else { "}" })?;
            return Ok(None);
        };
        if position != 0 {
            output.write_str(", ")?;
        }
        Ok(Some(super::values::ReprEntry {
            next,
            key: (key.word, key.kind),
            value: None,
        }))
    }
}
fn release_next_key<K, V>(entries: &mut [Option<Entry<K, V>>], next: &mut usize) -> bool {
    for slot in &mut entries[*next..] {
        *next += 1;
        if slot.take().is_some() {
            return true;
        }
    }
    false
}

impl ReleaseEntries for Mapping {
    fn needs_queue(&self) -> bool {
        self.tables.len() > 3
            && (self.value_kind.can_queue_release() || matches!(self.tables, Tables::Tuple(_)))
    }

    fn release_next(&mut self, next: &mut usize) -> bool {
        let tuple_keys = matches!(self.tables, Tables::Tuple(_));
        table!(&mut self.tables, table => {
            let len = table.entries.len();
            while *next < len {
                let slot = &mut table.entries[*next];
                *next += 1;
                if let Some(entry) = slot {
                    let word = std::mem::take(&mut entry.value);
                    if self.value_kind.raw() == 5 && word != 0 {
                        // A scalar set has no children to enqueue. Release
                        // consecutive leaves in order without suspending this
                        // table's traversal for each one.
                        // SAFETY: the entry transfers its object owner once.
                        let mut owner = unsafe { crate::ObjectOwner::from_raw(word as *const Object) };
                        if let Some(object) = crate::ObjectOwner::get_mut(&mut owner)
                            && matches!(object.0.0.get_mut(), Storage::Set(s) if matches!(s.key_kind(), 2 | 3 | 8))
                        {
                            continue;
                        }
                        super::records::release_object_word(owner);
                        return true;
                    }
                    // SAFETY: zero marks the dictionary owner as transferred.
                    unsafe { self.value_kind.release(word) };
                    if self.value_kind.can_queue_release() {
                        return true;
                    }
                }
            }
            // Dictionary values precede keys, both in insertion order.
            let mut key = *next - len;
            let pending = tuple_keys && release_next_key(&mut table.entries, &mut key);
            *next = len + key;
            pending
        })
    }
}

impl ReleaseEntries for Set {
    fn needs_queue(&self) -> bool {
        self.tables.len() > 3 && matches!(self.tables, Tables::Tuple(_))
    }

    fn release_next(&mut self, next: &mut usize) -> bool {
        let Tables::Tuple(table) = &mut self.tables else {
            unreachable!()
        };
        release_next_key(&mut table.entries, next)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        table!(&mut self.tables, table => {
            for entry in table.entries.iter_mut().flatten() {
                // SAFETY: each dictionary entry owns one word of the shared kind.
                unsafe { self.value_kind.release(entry.value) };
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IterationError {
    DictionarySize,
    DictionaryKeys,
    OrderedDictMutation,
    SetSize,
}
impl IterationError {
    fn message(self) -> &'static str {
        match self {
            Self::DictionarySize => "dictionary changed size during iteration",
            Self::DictionaryKeys => "dictionary keys changed during iteration",
            Self::OrderedDictMutation => "OrderedDict mutated during iteration",
            Self::SetSize => "Set changed size during iteration",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum IteratorKind {
    DictionaryKeys,
    DictionaryItems,
    Set,
}
pub(super) struct MappingIterator {
    owner: crate::ObjectOwner,
    /// Size for a dict or set; key version for an OrderedDict.
    expected: usize,
    position: Rc<Cell<usize>>,
    remaining: usize,
    kind: IteratorKind,
    exhausted: bool,
}

impl MappingIterator {
    /// Checks current size and snapshots owners before returning to a loop body.
    /// Exhaustion is permanent; size failures stay sticky after size restoration.
    fn next(&mut self) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, IterationError> {
        if self.exhausted {
            return Ok(None);
        }
        // SAFETY: the iterator and rooted mapping are distinct allocations;
        // snapshot acquisition cannot reenter and no storage reference escapes.
        let result = unsafe {
            self.owner.0.with(|storage| {
                if self.kind != IteratorKind::Set
                    && let Some(version) = storage.dictionary().order_version
                {
                    if self.remaining == 0 {
                        return Ok(None);
                    }
                    if version != self.expected {
                        return Err(IterationError::OrderedDictMutation);
                    }
                } else if storage.iteration_len(self.kind) != self.expected {
                    return Err(if self.kind == IteratorKind::Set {
                        IterationError::SetSize
                    } else {
                        IterationError::DictionarySize
                    });
                }
                let next = if self.kind == IteratorKind::Set {
                    storage
                        .set()
                        .table
                        .get()
                        .unwrap()
                        .tables
                        .next(self.position.get())
                        .map(|(position, key, ())| (position, key, None))
                } else {
                    let mapping = storage.dictionary();
                    mapping
                        .tables
                        .next(self.position.get())
                        .map(|(position, key, word)| {
                            let value = (self.kind == IteratorKind::DictionaryItems)
                                .then(|| mapping.value_kind.acquire(word));
                            (position, key, value)
                        })
                };
                if next.is_some() && self.kind != IteratorKind::Set && self.remaining == 0 {
                    return Err(IterationError::DictionaryKeys);
                }
                Ok(next)
            })
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                if matches!(
                    error,
                    IterationError::DictionaryKeys | IterationError::OrderedDictMutation
                ) {
                    self.exhausted = true;
                } else {
                    self.expected = usize::MAX;
                }
                return Err(error);
            }
        };
        if let Some((position, key, value)) = result {
            self.position.set(position);
            self.remaining = self.remaining.saturating_sub(1);
            Ok(Some((key, value)))
        } else {
            self.exhausted = true;
            Ok(None)
        }
    }
}

impl Storage {
    /// Borrow at most two keys in normal iteration order. The words stay rooted
    /// by this storage borrow. This avoids creating an iterator to unpack a pair.
    pub(super) fn first_two_keys(&self) -> (usize, u32, [Word; 2]) {
        fn keys<V: Copy>(table: &Tables<V>) -> (usize, u32, [Word; 2]) {
            let mut words = [0; 2];
            let size = table.len();
            if size == 2 {
                let mut dest = words.iter_mut();
                table.all(|key, _| {
                    *dest.next().unwrap() = key;
                    true
                });
            }
            (size, table.key_kind(), words)
        }
        match self {
            Self::Dictionary(dict) => keys(&dict.tables),
            Self::Set(set) => match set.table.get() {
                Some(table) => keys(&table.tables),
                None => (set.len, 2, [set.small[0].0, set.small[1].0]),
            },
            _ => unreachable!("checked mapping or set"),
        }
    }

    pub(super) fn dictionary(&self) -> &Mapping {
        match self {
            Self::Dictionary(value) => value,
            _ => fail("SystemError", "expected a dictionary object"),
        }
    }
    /// The missing-value policy and order tracking are part of the
    /// concrete mapping's class even through an erased view.
    pub(super) fn mapping_or_set_class(&self) -> Option<&'static str> {
        Some(match self {
            Self::Dictionary(mapping) if mapping.order_version.is_some() => {
                "collections.OrderedDict"
            }
            Self::Dictionary(mapping) => match mapping.missing {
                Missing::Raise => "dict",
                Missing::List(_) | Missing::Tuple | Missing::NoFactory => "collections.defaultdict",
                Missing::Zero => "collections.Counter",
            },
            // Inline integer sets are always mutable. A frozen set owns
            // its complete table even when it is empty.
            Self::Set(set) if set.table.get().is_some_and(|s| s.frozen) => "frozenset",
            Self::Set(_) => "set",
            _ => return None,
        })
    }

    /// Length of a mapping or set retained through a boxed Python value.
    pub(super) fn mapping_or_set_len(&self) -> Option<usize> {
        match self {
            Self::Dictionary(mapping) => Some(mapping.tables.len()),
            Self::Set(set) => Some(set.len()),
            _ => None,
        }
    }

    /// Subscribe with a rooted Python int without interpreting it as a different table key kind.
    pub(super) unsafe fn integer_subscript(
        &mut self,
        key: Word,
    ) -> Option<Result<OwnedWord, Error>> {
        let Self::Dictionary(mapping) = self else {
            return None;
        };
        // SAFETY: the caller keeps its native integer alive until the boxed key acquires it.
        let key = unsafe { WordKind::new(2).acquire(key) };
        Some(
            mapping
                .subscript_value(&key)
                .and_then(|item| item.ok_or_else(|| Error::key(key))),
        )
    }
    pub(super) fn dictionary_mut(&mut self) -> &mut Mapping {
        match self {
            Self::Dictionary(value) => value,
            _ => fail("SystemError", "expected a dictionary object"),
        }
    }
    fn set(&self) -> &SetOwner {
        match self {
            Self::Set(value) => value,
            _ => fail("SystemError", "expected a set object"),
        }
    }
    fn set_mut(&mut self) -> &mut SetOwner {
        match self {
            Self::Set(value) => value,
            _ => fail("SystemError", "expected a set object"),
        }
    }
    fn iteration_len(&self, kind: IteratorKind) -> usize {
        if kind == IteratorKind::Set {
            self.set().len()
        } else {
            self.dictionary().tables.len()
        }
    }
    fn iteration_position(&mut self, kind: IteratorKind) -> Rc<Cell<usize>> {
        if kind == IteratorKind::Set {
            self.set_mut()
                .table
                .get_mut()
                .unwrap()
                .tables
                .iterator_position()
        } else {
            self.dictionary_mut().tables.iterator_position()
        }
    }
    fn mapping_iterator_mut(&mut self) -> &mut MappingIterator {
        match self {
            Self::MappingIterator(value) => value,
            _ => fail("SystemError", "expected a mapping iterator"),
        }
    }
}

pub(super) struct FunctionCache {
    table: crate::ObjectOwner,
    hits: usize,
    misses: usize,
}

impl FunctionCache {
    fn new(key: u32, value: u32) -> Self {
        Self {
            // SAFETY: imre_dict_new returns an independent strong owner.
            table: unsafe { crate::ObjectOwner::from_raw(imre_dict_new(key, value)) },
            hits: 0,
            misses: 0,
        }
    }

    unsafe fn probe(&mut self, key: Word, capacity: i64) -> Result<bool, Error> {
        let hit = match capacity {
            0 => false,
            // SAFETY: the wrapper preserves this key's owner and layout.
            -1 => unsafe {
                self.table
                    .0
                    .with(|s| s.dictionary().tables.try_lookup(key))?
                    .is_some()
            },
            // SAFETY: only the private insertion order changes; no user code can run.
            _ => unsafe {
                self.table.0.with_mut(
                    |s| table!(&mut s.dictionary_mut().tables, table => table.promote(key)),
                )?
            },
        };
        if hit {
            self.hits += 1
        } else {
            self.misses += 1
        }
        Ok(hit)
    }

    unsafe fn insert(
        &mut self,
        key: Word,
        word: Word,
        capacity: i64,
    ) -> Result<Option<(OwnedWord, OwnedWord)>, Error> {
        // SAFETY: the caller roots both exact operands; displaced owners escape the borrow.
        unsafe {
            self.table.0.with_mut(|s| {
                let mapping = s.dictionary_mut();
                if mapping.tables.try_lookup(key)?.is_some() {
                    return Ok(None);
                }
                // Promotion changes slot order on each hit. Bounded caches
                // use the keyed index from birth, including after compaction.
                if capacity >= 0
                    && let Tables::Int(table) = &mut mapping.tables
                {
                    debug_assert_eq!(table.prefix.end, 0);
                    table.prefix.locator = Locator::Disabled;
                }
                let key = WordKind::new(mapping.tables.key_kind()).acquire(key);
                let value = mapping.value_kind.acquire(word);
                let old = mapping.insert(key, value)?;
                debug_assert!(old.is_none());
                // A negative capacity is unbounded (`maxsize=None`).
                if usize::try_from(capacity).map_or(true, |c| mapping.tables.len() <= c) {
                    return Ok(None);
                }

                // Reserve and insert first: an allocation error must not evict the oldest entry.
                let table = &mut mapping.tables;
                let oldest = table!(table, table => table.eviction_key());
                let (key, word) = table.remove(oldest.word)?.unwrap();
                mapping.update_ascii_int(key.word, 0);
                Ok(Some((key, OwnedWord::from_owned(word, mapping.value_kind))))
            })
        }
    }

    fn stat(&self, field: u32) -> usize {
        match field {
            0 => self.hits,
            1 => self.misses,
            // SAFETY: the registry roots this private table and no callbacks occur.
            3 => unsafe {
                self.table
                    .0
                    .with(|storage| storage.dictionary().tables.len())
            },
            _ => unreachable!("invalid cache statistic"),
        }
    }
}

thread_local! {
    static FUNCTION_CACHES: std::cell::RefCell<std::collections::HashMap<Word, crate::ObjectOwner>> =
        std::cell::RefCell::default();
}

/// Module decorators live for the program; dynamic ones own this same state directly.
#[unsafe(no_mangle)]
pub extern "C" fn imre_module_cache(id: Word, key: u32, value: u32) -> *const Object {
    FUNCTION_CACHES.with_borrow_mut(|caches| {
        let cache = caches.entry(id).or_insert_with(|| {
            // SAFETY: creation transfers an independent strong reference to the registry.
            unsafe { crate::ObjectOwner::from_raw(imre_cache_new(key, value)) }
        });
        crate::ObjectOwner::into_raw(cache.clone())
    })
}

/// Each application of a decorator owns its own counters, table and recency order.
#[unsafe(no_mangle)]
pub extern "C" fn imre_cache_new(key: u32, value: u32) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::FunctionCache(Box::new(FunctionCache::new(key, value))),
    ))))
}

impl Storage {
    fn cache(&self) -> &FunctionCache {
        match self {
            Self::FunctionCache(cache) => cache,
            _ => unreachable!("expected a private function cache"),
        }
    }

    fn cache_mut(&mut self) -> &mut FunctionCache {
        match self {
            Self::FunctionCache(cache) => cache,
            _ => unreachable!("expected a private function cache"),
        }
    }
}

/// # Safety
/// The caller roots a live private cache state for this read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cache_table(state: *const Object) -> *const Object {
    // SAFETY: an independent table owner leaves the borrow.
    crate::ObjectOwner::into_raw(unsafe { object(state).0.with(|s| s.cache().table.clone()) })
}

/// # Safety
/// Both the private state and its exact key are rooted through the lookup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cache_probe(state: *const Object, key: Word, capacity: i64) -> bool {
    // SAFETY: lookup preserves both owners and does not invoke user code.
    crate::finish(
        unsafe {
            object(state)
                .0
                .with_mut(|s| s.cache_mut().probe(key, capacity))
        },
        false,
    )
}

/// # Safety
/// State, key and value are live and have the kinds passed to the constructor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cache_insert(
    state: *const Object,
    key: Word,
    word: Word,
    capacity: i64,
) {
    // SAFETY: eviction transfers owners out of the storage borrow.
    let evicted = unsafe {
        object(state)
            .0
            .with_mut(|s| s.cache_mut().insert(key, word, capacity))
    };
    drop(crate::finish(evicted, None));
}

/// # Safety
/// The caller roots a private cache; field is hits, misses or current size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cache_stat(state: *const Object, field: u32) -> Word {
    // SAFETY: this read returns a plain count.
    Int::from_usize(unsafe { object(state).0.with(|s| s.cache().stat(field)) }).into_raw()
}

/// # Safety
/// The state belongs to a wrapper with the specified key and value kinds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cache_clear(state: *const Object, key: u32, value: u32) {
    let empty = FunctionCache::new(key, value);
    // SAFETY: displaced entries drop after the new state is installed and the borrow ends.
    drop(unsafe {
        object(state)
            .0
            .with_mut(|s| std::mem::replace(s.cache_mut(), empty))
    });
}

/// Look up one value lazily through a read-only string-key mapping view.
///
/// # Safety
/// Both handles are rooted; the mapping stores supported concrete or boxed values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_mapping_object_get(
    value: *const Object,
    key: *const Str,
) -> *const Object {
    // SAFETY: the shared dictionary borrow only retains the found value.
    let found = unsafe { object(value).0.with(|s| s.dictionary().logging_key(&*key)) };
    let Some(field) = found else {
        // SAFETY: the same dictionary and string key remain rooted.
        return unsafe { missing_key(value, key as Word) }.returning(std::ptr::null());
    };
    if field.kind.raw() == 5 {
        // The only accepted object-handle value layout is the existing box.
        return field.into_word() as *const Object;
    }
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ObjectValue(field),
    ))))
}

/// Creates a dictionary with concrete scalar keys and one shared value descriptor.
#[unsafe(no_mangle)]
pub extern "C" fn imre_dict_new(key_kind: u32, value_kind: u32) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Dictionary(TableOwner::new(Mapping::new(key_kind, value_kind))),
    ))))
}

/// Move parsed entries directly into a private, ordered dictionary.
pub(super) fn document_map(
    pairs: impl Iterator<Item = Result<(StrOwner, crate::ObjectOwner), Error>>,
) -> Result<crate::ObjectOwner, Error> {
    let mut mapping = TableOwner::try_new(Mapping::new(StrOwner::KIND, WordKind::OBJECT.raw()))?;
    let Tables::Str(table) = &mut mapping.tables else {
        unreachable!("string keys")
    };
    table.reserve(pairs.size_hint().0)?;
    for pair in pairs {
        let (key, value) = pair?;
        let old = table.insert(key, crate::ObjectOwner::as_ptr(&value) as Word)?;
        crate::ObjectOwner::into_raw(value);
        if let Some((_, word)) = old {
            // SAFETY: replacing a duplicate key returns the previous owned value.
            drop(unsafe { crate::ObjectOwner::from_raw(word as *const Object) });
        }
    }
    crate::ObjectOwner::try_new(Object(StorageCell::new(Storage::Dictionary(mapping))))
        .map_err(|_| Error::allocation())
}

/// Best-effort initial capacity for a loop inserting distinct range keys.
/// Reserve at most 2^20 ordered entries plus 1/32 growth space (33 MiB
/// on 64-bit targets). No hash buckets are allocated.
///
/// # Safety
/// The caller roots the dictionary (or passes null) and captured integer bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_reserve_range(
    owner: *const Object,
    start: Word,
    stop: Word,
    step: Word,
) {
    if owner.is_null() {
        return;
    }
    // SAFETY: the caller roots the range operands and no callbacks run.
    unsafe {
        let Some(trips) = crate::small_range_trips(start, stop, step) else {
            return;
        };
        if trips < 16 {
            return;
        }
        object(owner).0.with_mut(|s| {
            if let Tables::Int(table) = &mut s.dictionary_mut().tables
                && table.entries.capacity() == 0
            {
                // A deletion leaves a hole in the insertion order. Even
                // replacing a single key after a full range would otherwise
                // double the buffer and copy the entire prefix. Leave a
                // small uninitialized tail without extending the fill limit.
                let entries = trips.min(MAX_SPECULATIVE_ENTRIES);
                let _ = table.entries.try_reserve(entries + entries / 32);
            }
        });
    }
}

/// Identify the bound mapping's `OrderedDict` method through a base `dict` view.
///
/// # Safety
/// The caller holds a live mapping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_is_ordered(owner: *const Object) -> bool {
    // SAFETY: the caller roots the mapping during this shared borrow.
    unsafe {
        object(owner)
            .0
            .with(|s| s.dictionary().order_version.is_some())
    }
}

/// Select the bound dictionary's class before consuming the first key.
///
/// # Safety
/// The caller roots both mappings. `fresh` is a new, unreachable plain
/// dictionary with the result's key and value types.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_fromkeys_target(
    owner: *const Object,
    fresh: *const Object,
) -> *const Object {
    // SAFETY: only the receiver's class and missing-key policy leave its borrow.
    let (policy, ordered) = unsafe {
        object(owner).0.with(|storage| {
            let source = storage.dictionary();
            (source.missing, source.order_version.is_some())
        })
    };
    let missing = match policy {
        Missing::Zero => {
            return Error::new(
                Kind::NotImplementedError,
                "Counter.fromkeys() is undefined.  Use Counter(iterable) instead.",
            )
            .returning(std::ptr::null());
        }
        Missing::List(_) | Missing::Tuple | Missing::NoFactory => Missing::NoFactory,
        Missing::Raise => Missing::Raise,
    };
    // SAFETY: the target is still private; the result needs its own strong reference.
    unsafe {
        object(fresh).0.with_mut(|storage| {
            let target = storage.dictionary_mut();
            target.missing = missing;
            target.order_version = ordered.then_some(0);
        });
        crate::ObjectOwner::increment_strong_count(fresh);
    }
    fresh
}

/// Give the constructor's freshly populated dictionary OrderedDict identity.
///
/// # Safety
/// The argument is a rooted plain dictionary created for this constructor; no
/// user code has observed it. The result has an independent strong reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_ordered_dict(value: *const Object) -> *const Object {
    // SAFETY: the compiler creates this exact dictionary before the call.
    unsafe {
        object(value)
            .0
            .with_mut(|s| s.dictionary_mut().order_version = Some(0));
        crate::ObjectOwner::increment_strong_count(value);
    }
    value
}

/// Copies the mapping in insertion order, preserving its subscription policy.
/// The fresh mapping acquires its keys and values without duplicating them.
///
/// # Safety
/// The input is a rooted dictionary, Counter or closed default-list dictionary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_copy(value: *const Object) -> *const Object {
    // SAFETY: the source owns every copied word; insertion in the fresh table
    // hashes only closed immutable keys and cannot reenter the source.
    let result = unsafe {
        object(value)
            .0
            .with(|storage| storage.dictionary().copy_values(Ok))
    };
    let result = result.and_then(|copy| {
        let storage =
            Storage::Dictionary(TableOwner::try_new(copy).map_err(|_| Error::memory_error())?);
        crate::ObjectOwner::try_new(Object(StorageCell::new(storage)))
            .map(crate::ObjectOwner::into_raw)
            .map_err(|_| Error::memory_error())
    });
    super::exceptions::finish(result, std::ptr::null())
}

/// Constructs an integer-valued Counter with non-inserting zero subscriptions.
#[unsafe(no_mangle)]
pub extern "C" fn imre_counter_new(key_kind: u32) -> *const Object {
    let mut mapping = Mapping::new(key_kind, 2);
    mapping.missing = Missing::Zero;
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Dictionary(TableOwner::new(mapping)),
    ))))
}

/// Add the source counts in insertion order. Updating a counter from itself doubles each count.
///
/// # Safety
/// Both arguments root dictionaries with the same immutable key type and integer values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_counter_update(target: *const Object, source: *const Object) {
    // SAFETY: the iterator acquires the source and each pair before mutating the target.
    // When the handles alias, replacing a count leaves the source's keys intact.
    let updated = (|| unsafe {
        let iter = crate::ObjectOwner::from_raw(imre_dict_iter(source, 1));
        while let Some((key, Some(count))) = iter
            .0
            .with_mut(|s| s.mapping_iterator_mut().next())
            .expect("only counter values change during update")
        {
            let current = Int(imre_dict_get_default(target, key.word, 1));
            let total = Int(crate::imre_int_binary(current.0, count.word, 0));
            dict_set(target, key.word, total.0)?;
        }
        Ok(())
    })();
    crate::finish(updated, ());
}

/// Update a bound mapping without changing the position of existing keys.
///
/// # Safety
/// The caller roots dictionaries with the same closed key and value types.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_update(target: *const Object, source: *const Object) {
    // SAFETY: a Counter can arrive through a plain dict annotation. Its bound
    // method adds counts, even when the two arguments are the same object.
    if unsafe {
        object(target)
            .0
            .with(|s| s.dictionary().missing == Missing::Zero)
    } {
        // SAFETY: this policy guarantees integer values, and both rooted
        // dictionaries have the same key and value representations.
        unsafe { imre_counter_update(target, source) };
        return;
    }
    if target == source {
        return;
    }
    // SAFETY: each source pair acquires both owners before we borrow the
    // destination. Displaced owners are released outside that mutable borrow.
    let result = (|| unsafe {
        let mut position = 0;
        while let Some((next, key, value)) = object(source).0.with(|storage| {
            let mapping = storage.dictionary();
            mapping
                .tables
                .next(position)
                .map(|(next, key, word)| (next, key, mapping.value_kind.acquire(word)))
        }) {
            let old = object(target)
                .0
                .with_mut(|s| s.dictionary_mut().insert(key, value))?;
            drop(old);
            position = next;
        }
        Ok(())
    })();
    crate::finish(result, ());
}

/// Sums exact integers after evaluating the dictionary and the start value.
///
/// # Safety
/// The caller roots a dictionary of integers and a tagged integer start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_sum_values(mapping: *const Object, start: Word) -> Word {
    // SAFETY: no callbacks occur while reading these immutable integer values.
    unsafe {
        crate::imre_int_retain(start);
        let mut total = Int(start);
        object(mapping).0.with(|s| {
            s.dictionary().tables.all(|_, word| {
                total = total.add(&Int::borrow(word));
                true
            })
        });
        total.into_raw()
    }
}

/// # Safety
/// The dictionary or Counter stays rooted with exact integer values.
/// The input start and output are raw low words with no ownership.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_sum_word(mapping: *const Object, start: u64) -> u64 {
    let mut total = start;
    // SAFETY: the table owns the values and the reduction cannot reenter it.
    unsafe {
        object(mapping).0.with(|s| {
            s.dictionary().tables.all(|_, word| {
                total = total.wrapping_add(crate::prefix_words::low_word(&Int::borrow(word)));
                true
            })
        })
    };
    total
}

/// # Safety
/// `value` roots an exact Counter; addition only reads its immutable integer words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_counter_total(value: *const Object) -> Word {
    // SAFETY: the caller roots this integer mapping and the zero start is immediate.
    unsafe { imre_dict_sum_values(value, Int::small(0).unwrap().0) }
}

/// Tests multiset inclusion, optionally requiring at least one smaller count.
///
/// # Safety
/// Both arguments root exact integer-valued Counters; they may alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_counter_subset(
    left: *const Object,
    right: *const Object,
    strict: u32,
) -> u32 {
    if left == right {
        return u32::from(strict == 0);
    }
    // SAFETY: immutable visits borrow only rooted keys and integer counts.
    u32::from(unsafe {
        object(left).0.with(|a| {
            object(right).0.with(|b| {
                let mut smaller = false;
                a.dictionary().counter_counts_all(b.dictionary(), |order| {
                    smaller |= order < 0;
                    order <= 0
                }) && (strict == 0 || smaller)
            })
        })
    })
}

/// Attaches the exact element descriptor to a native `defaultdict(list)`.
#[unsafe(no_mangle)]
pub extern "C" fn imre_default_list_dict_new(key_kind: u32, element_kind: u32) -> *const Object {
    let mut mapping = Mapping::new(key_kind, if element_kind == 2 { 4 } else { 5 });
    mapping.missing = Missing::List(WordKind::new(element_kind));
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Dictionary(TableOwner::new(mapping)),
    ))))
}

/// Tuple buckets use the record representation even when their element is int.
#[unsafe(no_mangle)]
pub extern "C" fn imre_default_tuple_dict_new(key_kind: u32) -> *const Object {
    let mut mapping = Mapping::new(key_kind, 6);
    mapping.missing = Missing::Tuple;
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Dictionary(TableOwner::new(mapping)),
    ))))
}

/// # Safety
/// The caller roots a closed sequence-valued defaultdict.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_defaultdict_has_factory(value: *const Object) -> u32 {
    // SAFETY: only a flag leaves this immutable storage borrow.
    u32::from(unsafe {
        object(value)
            .0
            .with(|s| matches!(s.dictionary().missing, Missing::List(_) | Missing::Tuple))
    })
}

/// # Safety
/// The caller roots a list or tuple defaultdict with the given element kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_defaultdict_set_factory(
    value: *const Object,
    element: u32,
    enabled: u32,
) {
    // SAFETY: changing the factory preserves the exact storage kind. Even
    // through an alias, a record-valued table cannot become list-valued.
    unsafe {
        object(value).0.with_mut(|s| {
            let mapping = s.dictionary_mut();
            mapping.missing = if enabled == 0 {
                Missing::NoFactory
            } else if mapping.value_kind.raw() == 6 {
                Missing::Tuple
            } else {
                Missing::List(WordKind::new(element))
            };
        })
    };
}

/// An explicit call runs the factory before checking the table, even for an existing key.
///
/// # Safety
/// The caller roots the mapping and a key of its exact representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_defaultdict_missing(value: *const Object, key: Word) -> Word {
    // SAFETY: only copied factory metadata escapes the borrow.
    let policy = unsafe { object(value).0.with(|s| s.dictionary().missing) };
    match policy {
        Missing::NoFactory => {
            // SAFETY: the key remains rooted until the exception owns it.
            unsafe { missing_key(value, key) }.returning(0)
        }
        Missing::Tuple => {
            let tuple = match super::records::tuples::tuple_from_words(std::iter::empty()) {
                Ok(tuple) => tuple,
                Err(error) => return error.returning(0),
            };
            // SAFETY: the table and the new owner both contain exact records.
            unsafe { imre_dict_setdefault(value, key, tuple.word) }
        }
        Missing::List(element) => {
            let list = default_list(element);
            // SAFETY: the rooted default matches the table's values. On a hit
            // the unused factory result drops after the stored value is retained.
            unsafe { imre_dict_setdefault(value, key, list.word) }
        }
        Missing::Raise | Missing::Zero => {
            let class = if matches!(policy, Missing::Zero) {
                "Counter"
            } else {
                "dict"
            };
            Error::new(Kind::TypeError, format!("descriptor '__missing__' for 'collections.defaultdict' objects doesn't apply to a '{class}' object")).returning(0)
        }
    }
}

/// # Safety
/// `value` is a rooted dictionary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_len(value: *const Object) -> Word {
    // SAFETY: only its copied length escapes.
    Int::from_usize(unsafe { object(value).0.with(|s| s.dictionary().tables.len()) }).into_raw()
}
/// # Safety
/// Both inputs are rooted and `key` has the dictionary's exact key representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_contains(value: *const Object, key: Word) -> u32 {
    // SAFETY: the caller roots the dictionary and its exact-kind key.
    crate::finish(unsafe { contains_key(value, key) }.map(u32::from), 0)
}

/// Probe an integer key without invoking a missing-key policy.
///
/// # Safety
/// The rooted dictionary stores non-null objects. The integer key is rooted
/// through the call. Consume a hit before mutating or releasing the table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_probe_object(value: *const Object, key: Word) -> *const Object {
    // SAFETY: integer lookup is infallible. The mapping holds the borrowed owner.
    unsafe {
        object(value).0.with(|s| {
            let Tables::Int(table) = &s.dictionary().tables else {
                unreachable!("integer object keys")
            };
            table
                .lookup(key)
                .map_or(std::ptr::null(), |entry| entry.value as *const Object)
        })
    }
}

/// Test membership without invoking a missing-key policy or suppressing a key error.
pub(super) unsafe fn contains_key(value: *const Object, key: Word) -> Result<bool, Error> {
    // SAFETY: hashing/equality cannot call user code.
    unsafe {
        object(value).0.with(|s| {
            s.dictionary()
                .tables
                .try_lookup(key)
                .map(|found| found.is_some())
        })
    }
}
pub(super) unsafe fn try_lookup(
    value: *const Object,
    key: Word,
) -> Result<Option<OwnedWord>, Error> {
    // SAFETY: only an independently acquired value leaves storage.
    unsafe {
        object(value).0.with(|s| {
            let mapping = s.dictionary();
            Ok(mapping
                .tables
                .try_lookup(key)?
                .map(|word| mapping.value_kind.acquire(word)))
        })
    }
}
pub(super) unsafe fn lookup(value: *const Object, key: Word) -> Option<OwnedWord> {
    // SAFETY: both inputs stay rooted for this lookup.
    unsafe { try_lookup(value, key) }.unwrap_or_else(|error| error.returning(None))
}
unsafe fn missing_key(value: *const Object, key: Word) -> Error {
    // SAFETY: only copied key-kind metadata leaves storage.
    let kind = unsafe { object(value).0.with(|s| s.dictionary().tables.key_kind()) };
    // SAFETY: the caller roots the missing key until we acquire its exact kind.
    Error::key(unsafe { WordKind::new(kind).acquire(key) })
}
/// # Safety
/// Inputs are rooted exact kinds; success transfers a value owner. Check pending
/// before interpreting zero, which is also a valid nullable/scalar value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_get(value: *const Object, key: Word) -> Word {
    // SAFETY: a missing key without a factory becomes KeyError at this boundary.
    match unsafe { subscript(value, key) } {
        Ok(Some(owned)) => owned.into_word(),
        Err(error) => error.returning(0),
        // SAFETY: both roots outlive the lookup and the error's acquisition.
        Ok(None) => unsafe { missing_key(value, key) }.returning(0),
    }
}

/// Subscribe to an enum-keyed dictionary with an equal Python integer. KeyError
/// retains the original integer even when its enum member exists outside this map.
///
/// # Safety
/// The caller roots the ordinary dictionary and the supplied integer. The tag is
/// either the corresponding canonical scalar key or zero when no such member exists.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_get_enum_int(
    value: *const Object,
    tag: Word,
    key: Word,
) -> Word {
    // SAFETY: the enum-keyed table compares scalar tags without dereferencing them.
    match unsafe { try_lookup(value, tag) } {
        Ok(Some(value)) => value.into_word(),
        Err(error) => error.returning(0),
        // SAFETY: the original integer remains rooted until the exception acquires it.
        Ok(None) => Error::key(unsafe { WordKind::new(2).acquire(key) }).returning(0),
    }
}

/// Follow the dictionary's missing-key policy. Only a plain missing entry
/// returns None, allowing ChainMap to continue without constructing a KeyError.
pub(super) unsafe fn subscript(
    value: *const Object,
    key: Word,
) -> Result<Option<OwnedWord>, Error> {
    // SAFETY: this native subscription only hashes immutable keys and constructs
    // an empty builtin list, so no storage borrow crosses a user callback.
    unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.dictionary_mut().subscript(key))
    }
}

/// Gathers a dictionary's integer values in Unicode code-point order without
/// allocating a string owner for every key. A lazily built ASCII cache borrows
/// current dictionary values and is maintained by every mapping mutation.
///
/// # Safety
/// `text` is a rooted string and `value` is a rooted exact `dict[str, int]`.
/// The compiler proves the comprehension contains only these lookups, with no
/// callbacks or intervening mutations. Success transfers one list owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_gather_str_int(
    text: *const Str,
    value: *const Object,
) -> *const List {
    // SAFETY: the exact dictionary and immutable string remain rooted.
    unsafe { gather_str_int(&*text, value) }
}

/// Gathers directly from compiler-validated UTF-8 bytes without copying a string.
///
/// # Safety
/// `text` is rooted immutable bytes that already passed `imre_bytes_validate_utf8`
/// at the source decode expression. `value` is a rooted exact `dict[str, int]`,
/// with the same mutation-free comprehension proof as `imre_dict_gather_str_int`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_gather_bytes_int(
    text: *const Bytes,
    value: *const Object,
) -> *const List {
    // SAFETY: the compiler validates these exact immutable bytes before entry.
    let text = unsafe { std::str::from_utf8_unchecked(&*text) };
    // SAFETY: all borrowed contents and the exact dictionary remain rooted.
    unsafe { gather_str_int(text, value) }
}

/// Shares lookup, cache maintenance, and ownership between text and decoded bytes.
///
/// # Safety
/// `value` is a rooted exact `dict[str, int]`; no callbacks or mapping mutation
/// can occur during the gather. The borrowed text remains immutable throughout.
unsafe fn gather_str_int(text: &str, value: *const Object) -> *const List {
    // SAFETY: exact immutable keys, integer acquisition, and buffer allocation
    // cannot reenter. Only the internal lookup cache changes, and no borrowed
    // key/value or table address escapes this access.
    let result: Result<(Vec<Int>, bool), Error> = unsafe {
        object(value).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            let Tables::Str(table) = &mapping.tables else {
                fail(
                    "SystemError",
                    "string gather requires string dictionary keys",
                );
            };
            if mapping.value_kind != WordKind::new(2) {
                fail(
                    "SystemError",
                    "string gather requires integer dictionary values",
                );
            }
            if mapping.ascii_int.is_none() {
                let mut ascii = Box::new(AsciiIntCache::new());
                for entry in table.entries.iter().flatten() {
                    if let [character] = entry.key.as_bytes() {
                        ascii.set(*character, entry.value);
                    }
                }
                mapping.ascii_int = Some(ascii);
            }
            let missing = |character| {
                if mapping.missing == Missing::Zero {
                    Ok(Int::small(0).unwrap().0)
                } else {
                    let mut key = Str::new("");
                    key.push(character);
                    Err(Error::string_key(key))
                }
            };
            let ascii = mapping.ascii_int.as_deref().unwrap();
            let ascii_small = ascii.heap_values == 0 && text.is_ascii();
            let length = if ascii_small {
                text.len()
            } else {
                text.chars().count()
            };
            let mut values = crate::take_list_buffer(length);
            values
                .try_reserve_exact(length)
                .map_err(|_| Error::allocation())?;
            if ascii_small {
                // SAFETY: this path proved that all characters are ASCII and all
                // present values are small integers. The result has enough spare slots.
                let complete = ascii
                    .copy_small_ascii(text.as_bytes(), &mut values.spare_capacity_mut()[..length]);
                if !complete && mapping.missing != Missing::Zero {
                    let character = text
                        .bytes()
                        .find(|&byte| ascii.values[usize::from(byte)] == 0)
                        .expect("an ASCII key was missing");
                    return Err(missing(char::from(character)).expect_err("missing key raises"));
                }
                // SAFETY: the equal-length zip initialized every slot. The
                // cache proves all words are small integers, so an earlier
                // missing key leaves no heap owners in unpublished slots.
                values.set_len(length);
                return Ok((values, ascii.wide_immediates == 0));
            }
            for character in text.chars() {
                let word = if character.is_ascii() {
                    ascii.values[character as usize]
                } else {
                    let mut key = Str::new("");
                    key.push(character);
                    table
                        .position(string_hash(&key), &key)
                        .map_or(0, |position| {
                            table.entries[position].as_ref().unwrap().value
                        })
                };
                // Canonical Int words are nonzero, including the integer zero.
                let word = if word == 0 { missing(character)? } else { word };
                // SAFETY: this exact integer remains rooted by the dictionary;
                // the copied owner belongs to the fresh result or its cleanup.
                values.push((*Int::borrow(word)).clone());
            }
            Ok((values, false))
        })
    };
    match result {
        Ok((values, all_i32)) => {
            let list = crate::new_list_owner(values);
            if all_i32 {
                list.0.flags.set(crate::ALL_I32_LIST_VALUES);
            }
            crate::ListOwner::into_raw(list)
        }
        Err(error) => error.returning(std::ptr::null()),
    }
}
/// # Safety
/// Root the exact inputs; `out` is an aligned writable word outside runtime
/// storage. Missing leaves it untouched; success transfers one independently owned value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_try_get(value: *const Object, key: Word, out: *mut Word) -> u32 {
    // SAFETY: the caller roots the exact inputs.
    let Some(owned) = (unsafe { lookup(value, key) }) else {
        return 0;
    };
    // SAFETY: success permits this independent output slot.
    unsafe { out.write(owned.into_word()) };
    1
}

/// Repeat a group lookup without hashing when the last successful slot
/// still contains this key. The hint holds an index, never a stale owner.
///
/// # Safety
/// As for imre_dict_try_get. Both keys must be tuples of immutable,
/// hashable scalars. The hint is initialized, writable, and independent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_try_group(
    value: *const Object,
    key: Word,
    out: *mut Word,
    hint: *mut Word,
) -> u32 {
    // Identical scalar words suffice. Avoid comparing long strings or
    // integers on a failed hint, where we still need to hash the probe.
    let same = |a: &TupleKey, b: &TupleKey| {
        if a.0 == b.0 {
            return true;
        }
        // SAFETY: both keys own complete scalar tuple payloads. Equal
        // descriptors give the same concrete kind at each field.
        unsafe {
            let layout = super::records::descriptor(a.0);
            std::ptr::eq(layout, super::records::descriptor(b.0))
                && (0..layout.len()).all(|i| {
                    let kind = WordKind::new(*layout.kinds.add(i));
                    kind.read_record_field(a.0.add(i)) == kind.read_record_field(b.0.add(i))
                })
        }
    };
    // SAFETY: the live mapping and probe root both operands. Exact scalar
    // tuple comparison cannot reenter the mapping or invoke Python.
    let result = unsafe {
        object(value).0.with(|s| {
            let mapping = s.dictionary();
            let Tables::Tuple(table) = &mapping.tables else {
                unreachable!("tuple bucket keys")
            };
            let key = TupleKey::borrow(key);
            let entry = if let Some(Some(entry)) = table.entries.get(crate::usize_of(*hint))
                && same(&entry.key, &key)
            {
                entry
            } else {
                let (_, position) = table.locate(&key)?;
                let Some(position) = position else {
                    *hint = table.entries.len() as Word;
                    return Ok(0);
                };
                *hint = position as Word;
                table.entries[position].as_ref().unwrap()
            };
            out.write(mapping.value_kind.acquire(entry.value).into_word());
            Ok(1)
        })
    };
    crate::finish(result, 0)
}

/// # Safety
/// The eagerly evaluated default has the dictionary's exact value kind and is
/// rooted alongside both other inputs. Success always transfers one owned value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_get_default(
    value: *const Object,
    key: Word,
    default: Word,
) -> Word {
    // SAFETY: all declared input representations remain rooted.
    match unsafe { try_lookup(value, key) } {
        Ok(Some(owned)) => return owned.into_word(),
        Ok(None) => {}
        Err(error) => return error.returning(0),
    }
    // SAFETY: only copied representation metadata escapes this rooted read.
    let kind = unsafe { object(value).0.with(|s| s.dictionary().value_kind) };
    // SAFETY: the eager default remains rooted and has this exact value kind.
    unsafe { kind.acquire(default) }.into_word()
}

/// # Safety
/// The dictionary maps exact integers to mutable sets of kind `kind`.
/// Both scalar arguments and the dictionary remain rooted throughout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_set_add(
    value: *const Object,
    key: Word,
    kind: u32,
    member: Word,
) -> u32 {
    // SAFETY: scalar probes cannot reenter the mapping. The table owns
    // the set during insertion of its member, including on failure.
    let result = unsafe {
        object(value).0.with_mut(|s| {
            let mapping = s.dictionary_mut();
            let Tables::Int(table) = &mut mapping.tables else {
                unreachable!("integer bucket keys")
            };
            let key = IntKey::borrow(key);
            let (hash, position) = table.locate(&key)?;
            let bucket = if let Some(i) = position {
                table.entries[i].as_ref().unwrap().value as *const Object
            } else {
                let bucket = crate::ObjectOwner::from_raw(imre_set_new(kind));
                let word = crate::ObjectOwner::as_ptr(&bucket) as Word;
                table.insert_absent(hash, (*key).clone(), word)?;
                mapping.keys_changed();
                crate::ObjectOwner::into_raw(bucket)
            };
            set_add(bucket, member)
        })
    };
    crate::finish(result.map(|()| 1), 0)
}

/// Return the stored value or insert the already evaluated default, bypassing
/// the receiver's missing-key hook. Only a new entry changes iteration order.
///
/// # Safety
/// The mapping and both argument words are rooted with their exact declared kinds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_setdefault(
    value: *const Object,
    key: Word,
    default: Word,
) -> Word {
    // SAFETY: the arguments are rooted for the entire operation.
    unsafe { insert_default::<false>(value, key, default) }
}

/// Return an owned previous integer, or zero for a successful insertion.
/// As with setdefault the caller checks for an exception on failure.
///
/// # Safety
/// The caller roots an exact string-to-integer dictionary and compatible arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_insert_int(
    value: *const Object,
    key: Word,
    default: Word,
) -> Word {
    // SAFETY: even integer zero has a nonzero word. Absence is unambiguous.
    unsafe { insert_default::<true>(value, key, default) }
}

unsafe fn insert_default<const PREVIOUS: bool>(
    value: *const Object,
    key: Word,
    default: Word,
) -> Word {
    // SAFETY: all inputs remain rooted throughout the non-reentrant lookup and
    // insertion. The table retains its own value and the caller receives another owner.
    let result = unsafe {
        object(value).0.with_mut(|s| {
            let mapping = s.dictionary_mut();
            let (word, inserted) = if PREVIOUS {
                if let Some(word) = mapping.tables.recent_string(key) {
                    return Ok(mapping.value_kind.acquire(word).into_word());
                }
                let Tables::Str(table) = &mut mapping.tables else {
                    unreachable!()
                };
                table.store_borrowed::<false>(key, default)?
            } else {
                table!(&mut mapping.tables, t => t.store_borrowed::<false>(key, default))?
            };
            if inserted {
                mapping.value_kind.acquire(word).into_word();
                mapping.update_ascii_int(key, word);
                mapping.keys_changed();
                if PREVIOUS {
                    return Ok(0);
                }
            }
            Ok(mapping.value_kind.acquire(word).into_word())
        })
    };
    crate::finish(result, 0)
}

/// # Safety
/// Inputs match this dictionary's concrete types and can only close a traced record cycle.
/// Acquisition precedes mutation, including replacement of the sole stored owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_set(value: *const Object, key: Word, word: Word) -> u32 {
    // Immediate integer pairs need no extra owners. Keep the common append
    // independent of hashing, displacement and dispatch over other key types.
    if key & word & 1 != 0 {
        // SAFETY: both are immediate integers if the table has this layout.
        let inserted: Result<_, Error> = unsafe {
            object(value).0.with_mut(|s| {
                let mapping = s.dictionary_mut();
                if mapping.value_kind.raw() == 2
                    && let Tables::Int(table) = &mut mapping.tables
                    && table.entries.len() < table.entries.capacity()
                    && table.extend_prefix(&IntKey::borrow(key), word)?
                {
                    mapping.keys_changed();
                    return Ok(true);
                }
                Ok(false)
            })
        };
        match inserted {
            Ok(true) => return 1,
            Ok(false) => {}
            Err(error) => return error.returning(0),
        }
    }
    // SAFETY: generated arguments obey the native insertion contract.
    crate::finish(unsafe { dict_set(value, key, word) }.map(|()| 1), 0)
}

/// # Safety
/// The rooted container and words must have the exact declared kinds.
#[inline]
pub(super) unsafe fn dict_set(value: *const Object, key: Word, word: Word) -> Result<(), Error> {
    // SAFETY: all inputs remain rooted throughout the nonreentrant probe. Acquire
    // the new value before releasing any displaced owner outside the storage borrow.
    let old = unsafe {
        object(value).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            let (previous, inserted) =
                table!(&mut mapping.tables, table => table.store_borrowed::<true>(key, word))?;
            if mapping.value_kind.raw() != 2 || word & 1 == 0 {
                mapping.value_kind.acquire(word).into_word();
            }
            mapping.update_ascii_int(key, word);
            if inserted {
                mapping.keys_changed();
                Ok(None)
            } else {
                Ok(Some(OwnedWord::from_owned(previous, mapping.value_kind)))
            }
        })
    };
    old.map(drop)
}
/// Transfer the value owner. An exact integer key can be dropped during the
/// borrow because its destruction cannot run user code.
///
/// # Safety
/// The exact dictionary and key must remain rooted for the call.
#[inline(always)]
unsafe fn take_value(
    value: *const Object,
    key: Word,
) -> Result<(Option<OwnedWord>, Missing), Error> {
    // SAFETY: lookup/removal cannot reenter; returned values own their references.
    unsafe {
        let removed = object(value).0.with_mut(|s| {
            let mapping = s.dictionary_mut();
            let Tables::Int(table) = &mut mapping.tables else {
                return None;
            };
            let entry = table.remove(&IntKey::borrow(key)).unwrap();
            let value = entry.map(|entry| {
                mapping.keys_changed();
                OwnedWord::from_owned(entry.value, mapping.value_kind)
            });
            Some((value, mapping.missing))
        });
        if let Some(result) = removed {
            return Ok(result);
        }
        object(value)
            .0
            .with_mut(|s| {
                let mapping = s.dictionary_mut();
                let old = mapping
                    .tables
                    .remove(key)?
                    .map(|(key, word)| (key, OwnedWord::from_owned(word, mapping.value_kind)));
                mapping.update_ascii_int(key, 0);
                if old.is_some() {
                    mapping.keys_changed();
                }
                Ok((old, mapping.missing))
            })
            .map(|(pair, missing)| (pair.map(|(_, value)| value), missing))
    }
}
/// # Safety
/// The exact dictionary and key must be rooted; write an owned word to the
/// independent output slot only when a stored entry was removed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_try_pop(value: *const Object, key: Word, out: *mut Word) -> u32 {
    // SAFETY: roots and output satisfy the caller contract.
    let old = match unsafe { take_value(value, key) } {
        Ok((old, _)) => old,
        Err(error) => return error.returning(0),
    };
    let Some(value) = old else {
        return 0;
    };
    // SAFETY: only success writes one owned word to the independent output slot.
    unsafe { out.write(value.into_word()) };
    1
}
/// Remove the last resident pair, preserving both owners for the returned tuple.
///
/// # Safety
/// The caller roots the exact dictionary and provides independent output slots.
/// Only a successful call writes to the slots, transferring one owner to each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_popitem(
    dictionary: *const Object,
    key_out: *mut Word,
    value_out: *mut Word,
) {
    // SAFETY: the removed key roots its cache lookup and the dictionary owns the value.
    let pair = unsafe {
        object(dictionary).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            let (key, value) = table!(&mut mapping.tables, table => table.pop_last())?;
            mapping.update_ascii_int(key.word, 0);
            mapping.keys_changed();
            Some((key, OwnedWord::from_owned(value, mapping.value_kind)))
        })
    };
    if let Some((key, value)) = pair {
        // SAFETY: each output slot receives one independently owned word.
        unsafe {
            key_out.write(key.into_word());
            value_out.write(value.into_word());
        }
    } else {
        Error::string_key(Str::from("popitem(): dictionary is empty")).raise();
    }
}

/// # Safety
/// The exact dictionary, key, and (unless required) value-typed default must
/// remain rooted. An absent required key sets KeyError; otherwise return one owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_pop(
    value: *const Object,
    key: Word,
    default: Word,
    required: u32,
) -> Word {
    // SAFETY: all inputs remain rooted across the removal.
    let old = match unsafe { take_value(value, key) } {
        Ok((old, _)) => old,
        Err(error) => return error.returning(0),
    };
    if let Some(value) = old {
        return value.into_word();
    }
    if required != 0 {
        // SAFETY: a failed removal leaves the key and its dictionary rooted.
        return unsafe { missing_key(value, key) }.returning(0);
    }
    // SAFETY: the eager fallback has the declared value kind.
    unsafe {
        object(value)
            .0
            .with(|s| s.dictionary().value_kind.acquire(default))
    }
    .into_word()
}
/// # Safety
/// Root the dictionary and its exact key. Missing raises KeyError in ordinary
/// dictionaries and is a no-op for a Counter. Drop removed owners after mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_delete(value: *const Object, key: Word) -> u32 {
    // SAFETY: inputs remain rooted until after the operation.
    let (old, missing) = match unsafe { take_value(value, key) } {
        Ok(removed) => removed,
        Err(error) => return error.returning(0),
    };
    if old.is_none() && missing != Missing::Zero {
        // SAFETY: the missing input remains rooted after the failed lookup.
        return unsafe { missing_key(value, key) }.returning(0);
    }
    drop(old);
    1
}

/// # Safety
/// The caller roots an exact dictionary owner throughout the mutation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_clear(value: *const Object) {
    // SAFETY: all stored words transfer to the detached table. Destruction
    // happens after the exclusive storage borrow ends.
    let previous = unsafe {
        object(value)
            .0
            .with_mut(|s| s.dictionary_mut().take_contents())
    };
    drop(previous);
}

/// # Safety
/// Root a dictionary. Mode0 yields keys, mode1 items. Release the internal
/// iterator on every loop exit and never store it in a user container.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_iter(value: *const Object, mode: u32) -> *const Object {
    let kind = match mode {
        0 => IteratorKind::DictionaryKeys,
        1 => IteratorKind::DictionaryItems,
        _ => fail("SystemError", "invalid dictionary iteration mode"),
    };
    // SAFETY: the caller roots this exact container shape.
    unsafe { new_iterator(value, kind) }
}
unsafe fn new_iterator(value: *const Object, kind: IteratorKind) -> *const Object {
    // SAFETY: acquire an independent root before reading mutable cursor metadata.
    let owner = unsafe { crate::ObjectOwner::acquire_word(value as Word) };
    // SAFETY: the independent owner roots storage; only an owned cursor and size escape.
    let (position, length, expected) = unsafe {
        owner.0.with_mut(|s| {
            let length = s.iteration_len(kind);
            let expected = match kind {
                IteratorKind::Set => length,
                _ => s.dictionary().order_version.unwrap_or(length),
            };
            (s.iteration_position(kind), length, expected)
        })
    };
    let iterator = MappingIterator {
        owner,
        expected,
        position,
        remaining: length,
        kind,
        exhausted: false,
    };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::MappingIterator(iterator),
    ))))
}
#[unsafe(no_mangle)]
pub extern "C" fn imre_set_new(kind: u32) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Set(if kind == 2 {
            SetOwner::empty_ints()
        } else {
            TableOwner::new(Set::new(Tables::new(kind), false)).into()
        }),
    ))))
}

/// Copy the values before publishing the immutable integer table.
///
/// # Safety
/// The caller roots a native integer list and checks pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_frozenset_ints(source: *const List) -> *const Object {
    // SAFETY: the input is rooted throughout insertion. Exact integer
    // hashing and equality never call back into the borrowed list.
    let result = unsafe {
        (&*source).0.with(|values| {
            Set::collect_keys(
                2,
                values
                    .iter()
                    .map(|number| Ok(WordKind::new(2).acquire(number.0))),
                true,
            )
        })
    };
    crate::finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

/// Materialize an immutable string set from an exact list of strings.
///
/// # Safety
/// The caller roots the list and checks pending state before using the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_frozenset_strings(source: *const Object) -> *const Object {
    // SAFETY: the source roots each exact string and insertion cannot reenter Python.
    let result = unsafe {
        object(source).0.with(|s| {
            Set::string_set(
                s.sequence()?
                    .strings()
                    .map(|(word, _)| Ok(WordKind::new(3).acquire(word))),
                true,
            )
        })
    };
    crate::finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

/// Return the immutable standard library name set for the Python language target.
#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_stdlib_module_names() -> *const Object {
    thread_local! {
        static NAMES: std::cell::OnceCell<crate::ObjectOwner> = const { std::cell::OnceCell::new() };
    }
    NAMES.with(|root| {
        if let Some(names) = root.get() {
            return crate::ObjectOwner::into_raw(names.clone());
        }
        let names = crate::sys::STDLIB_MODULE_NAMES.lines();
        match Set::names(names, true) {
            Ok(names) => crate::ObjectOwner::into_raw(root.get_or_init(|| names).clone()),
            Err(error) => error.returning(std::ptr::null()),
        }
    })
}

/// Reads distinct string keys directly from their source indexes and sorts the
/// resulting list. Each dictionary already supplies unique keys and their hashes.
///
/// # Safety
/// The array contains two to four rooted dictionaries with exact string keys.
/// No callback or mutation occurs until every result owner has been acquired.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sorted_string_keys(
    sources: *const *const Object,
    count: Word,
) -> *const Object {
    fn strings(storage: &Storage) -> &Table<StrOwner, Word> {
        let Tables::Str(table) = &storage.dictionary().tables else {
            fail("SystemError", "expected a dictionary with string keys")
        };
        table
    }
    let count = crate::usize_of(count);
    // SAFETY: every array element is an immutable, rooted dictionary handle.
    let sources = unsafe { std::slice::from_raw_parts(sources, count) };
    let mut result = super::Words::new(3);
    for (index, &source) in sources.iter().enumerate() {
        let previous = &sources[..index];
        if previous.contains(&source) {
            continue;
        }
        // SAFETY: duplicate handles are skipped, so each nested read is of a
        // distinct immutable table. Only acquired string owners escape the reads.
        let gathered = unsafe {
            object(source).0.with(|storage| {
                let table = strings(storage);
                result
                    .values
                    .try_reserve(table.len().saturating_sub(result.values.len()))
                    .ok()?;
                for entry in table.entries.iter().flatten() {
                    if !previous.iter().any(|&other| {
                        object(other).0.with(|storage| {
                            strings(storage).position(entry.hash, &entry.key).is_some()
                        })
                    }) {
                        // Disjoint inputs can exceed the initial reservation.
                        result.values.try_reserve(1).ok()?;
                        result.values.push(entry.key.clone().into_word());
                    }
                }
                Some(())
            })
        };
        if gathered.is_none() {
            super::exceptions::sequence_allocation_failed();
            return std::ptr::null();
        }
    }
    let list = result.into_object();
    // SAFETY: the list has not escaped and owns each distinct immutable key.
    unsafe {
        list.0.with_mut(|storage| {
            let Storage::Sequence(words) = storage else {
                unreachable!()
            };
            super::stdlib::sort_strings(&mut words.values, super::stdlib::StringSort::Distinct);
        });
    }
    crate::ObjectOwner::into_raw(list)
}

/// Creates a fresh set from two evaluated key views or sets. A direct view
/// borrows its dictionary here, so effects in the other operand remain visible.
///
/// # Safety
/// Both inputs are rooted dictionaries or sets with the same immutable key kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_key_union(
    left: *const Object,
    right: *const Object,
) -> *const Object {
    let key_kind = |storage: &Storage| match storage {
        Storage::Dictionary(dict) => dict.tables.key_kind(),
        Storage::Set(set) => set.key_kind(),
        _ => fail("SystemError", "expected dictionary keys or a set"),
    };
    // SAFETY: the exact key descriptor is copied from the rooted left operand.
    let kind = unsafe { object(left).0.with(key_kind) };
    let mut result = Tables::new(kind);
    for source in std::iter::once(left).chain((left != right).then_some(right)) {
        // SAFETY: the destination is private and distinct from both inputs. All
        // hash operations use sealed immutable keys and cannot call user code.
        let copied = unsafe {
            object(source).0.with(|storage| match storage {
                Storage::Dictionary(dict) => dict.tables.copy_keys(&mut result),
                Storage::Set(set) => set.full()?.tables.copy_keys(&mut result),
                _ => unreachable!("the checker proves both key sources"),
            })
        };
        if let Err(error) = copied {
            return error.returning(std::ptr::null());
        }
    }
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::Set(TableOwner::new(Set::new(result, false)).into()),
    ))))
}
/// Intersect two key views or sets, or a string set with a list of strings.
/// The output owns each selected key, including when the operands alias.
///
/// # Safety
/// Both operands must remain rooted and share the same immutable key type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_key_intersection(
    left: *const Object,
    right: *const Object,
) -> *const Object {
    // SAFETY: both checked inputs remain rooted across the filter.
    unsafe { key_filter(left, right, true) }
}

/// Returns keys in the left set or dictionary view that the right does not contain.
///
/// # Safety
/// Both operands must remain rooted and share the same immutable key type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_key_difference(
    left: *const Object,
    right: *const Object,
) -> *const Object {
    // SAFETY: both checked inputs remain rooted across the filter.
    unsafe { key_filter(left, right, false) }
}

unsafe fn key_filter(
    left: *const Object,
    right: *const Object,
    keep_present: bool,
) -> *const Object {
    // SAFETY: the operands are immutably borrowed. All inserts target the fresh
    // result, and exact scalar key hashing cannot reenter user code.
    let result = unsafe {
        object(left).0.with(|left| {
            let kind = match left {
                Storage::Dictionary(dict) => dict.tables.key_kind(),
                Storage::Set(set) => set.key_kind(),
                _ => unreachable!("expected dictionary keys or set"),
            };
            let result = crate::ObjectOwner::from_raw(imre_set_new(kind));
            object(right).0.with(|right| {
                // set[str].intersection(list[str]) retains the first
                // matching key from the iterable, including its identity.
                if let Storage::Sequence(_) = right {
                    debug_assert!(keep_present && kind == 3);
                    let set = left.set().full()?;
                    let target = crate::ObjectOwner::as_ptr(&result);
                    for (key, text) in right.sequence()?.strings() {
                        if set.contains_str(text.as_str()) {
                            set_add(target, key)?;
                            if object(target).0.with(|s| s.set().len()) == set.tables.len() {
                                break;
                            }
                        }
                    }
                    return Ok(());
                }
                let select = |key| {
                    let present = match right {
                        Storage::Dictionary(dict) => dict.tables.try_lookup(key)?.is_some(),
                        Storage::Set(set) => set.full()?.tables.try_lookup(key)?.is_some(),
                        _ => unreachable!("expected dictionary keys or set"),
                    };
                    if present == keep_present {
                        set_add(crate::ObjectOwner::as_ptr(&result), key)?;
                    }
                    Ok(())
                };
                match left {
                    Storage::Dictionary(dict) => dict.tables.try_for_each(|key, _| select(key)),
                    Storage::Set(set) => set.full()?.tables.try_for_each(|key, ()| select(key)),
                    _ => unreachable!(),
                }
            })?;
            Ok(crate::ObjectOwner::into_raw(result))
        })
    };
    crate::finish(result, std::ptr::null())
}

/// # Safety
/// `value` is a rooted set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_len(value: *const Object) -> Word {
    // SAFETY: only the copied length escapes storage.
    Int::from_usize(unsafe { object(value).0.with(|s| s.set().len()) }).into_raw()
}

/// # Safety
/// Both handles are rooted. The set and list contain only exact strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_str_disjoint(keys: *const Object, fields: *const Object) -> u32 {
    // SAFETY: neither operand can invoke user code. The sequence roots its strings.
    unsafe {
        object(fields).0.with(|storage| {
            let fields = match storage.sequence() {
                Ok(fields) => fields,
                Err(error) => return error.returning(0),
            };
            object(keys).0.with(|storage| {
                let set = storage.set().table.get().unwrap();
                u32::from(
                    !fields
                        .values
                        .iter()
                        .any(|&key| set.contains_str(&*(key as *const Str))),
                )
            })
        })
    }
}

/// # Safety
/// Both the exact string set and immutable source remain rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_split_disjoint(
    keys: *const Object,
    source: *const Str,
    low: u64,
    high: u64,
    strip: u32,
) -> u32 {
    // SAFETY: the compiler supplies rooted owners throughout the scan.
    let (keys, mut text) = unsafe { (object(keys), (*source).as_str()) };
    let separator = |c: char| {
        let mask = if (c as u32) < 64 { low } else { high };
        c.is_ascii() && (mask >> (c as u32 & 63)) & 1 != 0
    };
    if strip != 0 {
        text = text.trim_matches(|c| separator(c) || super::python_whitespace(c));
    }
    // SAFETY: exact string probes cannot mutate the borrowed set.
    unsafe {
        keys.0.with(|storage| {
            let set = storage.set().table.get().unwrap();
            // Explicit split keeps empty fields, even for an empty source.
            u32::from(!text.split(separator).any(|field| set.contains_str(field)))
        })
    }
}

/// Join whitespace-delimited words, replacing or omitting those absent from a set.
///
/// # Safety
/// All operands are rooted native owners. Only the replacement may be null.
/// The set contains exact strings, so borrowed probes cannot invoke user code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_set_words(
    separator: *const Str,
    source: *const Str,
    keys: *const Object,
    replacement: *const Str,
) -> *const Str {
    // SAFETY: all operands remain live throughout the traversal.
    let (separator, text, keys, missing) =
        unsafe { (&*separator, &*source, object(keys), replacement.as_ref()) };
    let join = |storage: &mut Storage| {
        let mut contains = storage.set_mut().table.get_mut().unwrap().word_membership();
        let text = text.as_str();
        let mut words = super::whitespace_words(text).filter_map(|word| {
            if contains(word) {
                Some(((word.len() == text.len()).then_some(source), word))
            } else {
                missing.map(|r| (Some(replacement), r.as_str()))
            }
        });
        let Some((owner, first)) = words.next() else {
            return super::text::try_owned_string("").map(StrOwner::into_raw);
        };
        let Some(second) = words.next() else {
            if let Some(owner) = owner {
                // SAFETY: a singleton join returns its item. A whole input or
                // replacement still has its caller-owned reference.
                unsafe { StrOwner::increment_strong_count(owner) };
                return Ok(owner);
            }
            return super::text::try_owned_string(first).map(StrOwner::into_raw);
        };
        let separator = separator.as_str();
        let mut out = String::new();
        let mut part = first;
        let mut retained = owner.is_none();
        for (owner, next) in std::iter::once(second).chain(words) {
            // Retained fields borrow the same input in ascending order. When
            // their gap already matches the separator, copy the run just once.
            if retained
                && owner.is_none()
                && let [byte] = separator.as_bytes()
            {
                let start = part.as_ptr().addr() - text.as_ptr().addr();
                let end = start + part.len();
                let next_start = next.as_ptr().addr() - text.as_ptr().addr();
                if next_start == end + 1 && text.as_bytes()[end] == *byte {
                    part = &text[start..next_start + next.len()];
                    continue;
                }
            }
            let mut needed = part.len() + separator.len();
            if out.capacity() == 0 {
                // Bound the initial reservation for sparse selections.
                needed = needed.max(text.len().min(4096));
            }
            out.try_reserve(needed).map_err(|_| Error::allocation())?;
            out.push_str(part);
            out.push_str(separator);
            part = next;
            retained = owner.is_none();
        }
        if out.capacity() == 0 {
            return super::text::try_owned_string(part).map(StrOwner::into_raw);
        }
        out.try_reserve(part.len())
            .map_err(|_| Error::allocation())?;
        out.push_str(part);
        super::stdlib::own_joined(Str::from(out)).map(StrOwner::into_raw)
    };
    // SAFETY: this callback-free scan updates only the private probe cache.
    let result = unsafe { keys.0.with_mut(join) };
    crate::finish(result, std::ptr::null())
}

/// Collect matching Unicode characters in encounter order, acquiring only selected keys.
///
/// # Safety
/// Both inputs are rooted native owners. The set contains exact strings. A null
/// result signals an allocation failure and leaves an exception pending.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_filter_character_set(
    text: *const Str,
    allowed: *const Object,
    below: u32,
) -> *const Object {
    // SAFETY: the caller roots both owners for the filter.
    unsafe { filter_character_set(text, allowed, below, false) }
}

/// Collects matching characters only when the result is nonempty.
///
/// # Safety
/// Both inputs are rooted native owners and the set contains exact strings.
/// Null denotes an empty result or, with a pending exception, an allocation failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_filter_nonempty_character_set(
    text: *const Str,
    allowed: *const Object,
    below: u32,
) -> *const Object {
    // SAFETY: the caller roots both owners for the filter.
    unsafe { filter_character_set(text, allowed, below, true) }
}

/// Filters exact strings while the caller roots the inputs. Empty selections
/// may use a null sentinel when the caller can prove their identity is private.
unsafe fn filter_character_set(
    text: *const Str,
    allowed: *const Object,
    below: u32,
    omit_empty: bool,
) -> *const Object {
    // SAFETY: both inputs stay rooted. Updating the private lookup and comparing
    // exact strings cannot reenter the set.
    let result = unsafe {
        let text = &*text;
        object(allowed).0.with_mut(|storage| {
            let (keys, ascii) = storage.set_mut().table.get_mut().unwrap().character_keys();
            let mut remaining = text.as_str();
            if omit_empty && let Some(members) = ascii {
                // All preceding bytes were rejected ASCII, so the first candidate starts a scalar.
                let Some(first) = remaining.as_bytes().iter().position(|&byte| {
                    !byte.is_ascii() || u32::from(byte) < below || members[usize::from(byte)]
                }) else {
                    return Ok(std::ptr::null());
                };
                remaining = &remaining[first..];
            }
            let mut selected = remaining.chars().filter_map(|c| {
                let mut buffer = [0; 4];
                let key = c.encode_utf8(&mut buffer);
                let present = u32::from(c) < below
                    || match ascii {
                        Some(members) if c.is_ascii() => members[c as usize],
                        _ => keys.position(string_hash(key), &*key).is_some(),
                    };
                present.then(|| {
                    super::text::try_owned_string(key).map(|key| {
                        OwnedWord::from_owned(StrOwner::into_raw(key) as Word, WordKind::new(3))
                    })
                })
            });
            if omit_empty {
                let Some(first) = selected.next() else {
                    return Ok(std::ptr::null());
                };
                Set::string_set(std::iter::once(first).chain(selected), false)
                    .map(crate::ObjectOwner::into_raw)
            } else {
                Set::string_set(selected, false).map(crate::ObjectOwner::into_raw)
            }
        })
    };
    crate::finish(result, std::ptr::null())
}

/// Rejects an ASCII case conversion when the set has no key of that byte length.
///
/// # Safety
/// The caller roots the native set and immutable string for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_case_length_possible(
    value: *const Object,
    text: *const Str,
) -> u32 {
    // SAFETY: both borrowed operands remain live throughout the metadata read.
    unsafe {
        let text = &*text;
        u32::from(object(value).0.with(|storage| {
            let Some(set) = storage.set().table.get() else {
                return true;
            };
            !matches!(set.tables, Tables::Str(_))
                || set.string_lengths & Set::length_bit(text.len()) != 0
                || !text.is_ascii()
        }))
    }
}

/// # Safety
/// Root the string set and source and supply the source's initialized span
/// table. The index must be below the number of requested spans.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_contains_field(
    source: *const Str,
    fields: *const Word,
    index: u32,
    value: *const Object,
) -> i32 {
    // SAFETY: the span table covers this index, including missing fields.
    let Some(range) = (unsafe { super::field_range(fields, index) }) else {
        return Error::index().returning(-1);
    };
    // SAFETY: split offsets are UTF-8 boundaries and both operands remain live.
    i32::from(unsafe {
        let key = &(&*source)[range];
        object(value)
            .0
            .with(|storage| storage.set().table.get().unwrap().contains_str(key))
    })
}

/// # Safety
/// Root both the set and its exact-kind scalar key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_contains(value: *const Object, key: Word) -> u32 {
    // SAFETY: hashing/equality cannot reenter user code.
    u32::from(unsafe {
        object(value).0.with(|storage| {
            let owner = storage.set();
            let Some(set) = owner.table.get() else {
                return owner.small[..owner.len].iter().any(|k| k.0 == key);
            };
            if let Tables::Str(_) = &set.tables
                && set.string_lengths != u64::MAX
                && set.string_lengths & Set::length_bit((&*(key as *const Str)).len()) == 0
            {
                return false;
            }
            set.tables.lookup(key).is_some()
        })
    })
}
/// # Safety
/// Root the set and exact key, including keys rooted only by this set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_add(value: *const Object, key: Word) {
    // SAFETY: generated arguments obey the native insertion contract.
    crate::finish(unsafe { set_add(value, key) }, ());
}

/// # Safety
/// Root the set throughout the call. All aliases retain the same object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_clear(value: *const Object) -> u32 {
    // SAFETY: detach before dropping key owners. A tuple key can itself
    // contain owners whose release needs the deferred destruction queue.
    let detached = unsafe {
        object(value).0.with_mut(|storage| {
            let set = storage.set_mut();
            let Some(table) = set.table.get_mut() else {
                // Inline storage contains only immediate integers.
                set.len = 0;
                return Ok(None);
            };
            let tables = table.mutable_tables("clear")?;
            if tables.len() == 0 {
                return Ok(None);
            }
            let mut empty = TableOwner::try_new(Set::new(Tables::new(tables.key_kind()), false))?;
            tables.transfer_iterators(&mut empty.tables);
            Ok(Some(std::mem::replace(table, empty)))
        })
    };
    crate::finish(
        detached.map(|entries| {
            drop(entries);
            1
        }),
        0,
    )
}

/// Test containment without materializing a table for inline integer
/// keys, copying owners, or creating an observable iteration cursor.
///
/// # Safety
/// Both sets have the same checked key type. The caller roots both
/// owners and all of their keys until this read-only operation returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_subset(
    left: *const Object,
    right: *const Object,
    strict: u32,
) -> u32 {
    if left == right {
        return u32::from(strict == 0);
    }
    // SAFETY: exact-kind lookups do not call Python code or mutate
    // either table. A compact set contains canonical immediate integers.
    u32::from(unsafe {
        object(left).0.with(|a| {
            object(right).0.with(|b| {
                let (a, b) = (a.set(), b.set());
                if a.len() > b.len() || (strict != 0 && a.len() == b.len()) {
                    return false;
                }
                debug_assert_eq!(a.key_kind(), b.key_kind());
                match (a.table.get(), b.table.get()) {
                    (Some(x), Some(y)) => x.tables.all(|key, ()| y.tables.lookup(key).is_some()),
                    (None, Some(y)) => a.integers().all(|key| y.tables.lookup(key.0).is_some()),
                    (_, None) => a
                        .integers()
                        .all(|key| b.integers().any(|other| key.0 == other.0)),
                }
            })
        })
    })
}

/// # Safety
/// Both sets must remain rooted and have the same exact key kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_update(value: *const Object, source: *const Object) -> u32 {
    // SAFETY: skip aliases before borrowing the source. Copying immutable
    // keys cannot reenter either set and preserves the target's cursors.
    let result = unsafe {
        object(value).0.with_mut(|target| {
            let target = target.set_mut();
            if source != value {
                object(source).0.with(|s| target.update(s.set()))?;
            } else if let Some(table) = target.table.get_mut() {
                table.mutable_tables("update")?;
            }
            Ok(1)
        })
    };
    crate::finish(result, 0)
}

/// # Safety
/// The caller roots a set of exact integers. Return an independently owned list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_sorted_ints(value: *const Object) -> *const List {
    // SAFETY: copy into private list storage without invoking any callbacks.
    // The keys are distinct, so sorting never needs to preserve ties.
    let result = unsafe {
        object(value).0.with(|storage| {
            let set = storage.set();
            let list = crate::try_new_list(Vec::new()).map_err(|_| Error::allocation())?;
            list.0.with_mut(|values| {
                values
                    .try_reserve_exact(set.len())
                    .map_err(|_| Error::allocation())?;
                values.extend(set.integers().cloned());
                if values.iter().all(|key| key.as_small().is_some()) {
                    // Signed tagged words preserve immediate integer order.
                    values.sort_unstable_by_key(|key| key.0 as i64);
                } else {
                    values.sort_unstable_by(Int::cmp);
                }
                Ok(())
            })?;
            Ok(crate::ListOwner::into_raw(list))
        })
    };
    crate::finish(result, std::ptr::null())
}

/// Borrow a private sorted snapshot until the compiler releases its owner.
///
/// # Safety
/// Root an exact integer set. Supply separate writable slots for two words,
/// a length, and an owner. Keep the words and owner alive throughout iteration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_sorted_snapshot(
    value: *const Object,
    pair: *mut [Word; 2],
    len: *mut Word,
    owner: *mut *const List,
) -> *const Word {
    // SAFETY: neither result borrows the source. Inline keys are immediate,
    // and the full list owns its keys and remains private and immutable.
    unsafe {
        if object(value).0.with(|storage| {
            let set = storage.set();
            if set.table.get().is_some() {
                return false;
            }
            let [a, b] = set.small.each_ref().map(|key| key.0);
            pair.write(if set.len == 2 && (a as i64) > (b as i64) {
                [b, a]
            } else {
                [a, b]
            });
            len.write(set.len as Word);
            owner.write(std::ptr::null());
            true
        }) {
            return pair.cast();
        }
        let list = imre_set_sorted_ints(value);
        if list.is_null() {
            return std::ptr::null();
        }
        owner.write(list);
        len.write((*list).0.with(|words| words.len()) as Word);
        crate::imre_list_data_readonly(list)
    }
}

/// # Safety
/// The rooted container and words must have the exact declared kinds.
pub(super) unsafe fn set_add(value: *const Object, key: Word) -> Result<(), Error> {
    // SAFETY: the caller roots the exact key through this non-reentrant
    // operation. Only a new table entry acquires the key.
    unsafe {
        object(value).0.with_mut(|s| {
            let set = s.set_mut();
            if set.insert_small(key) {
                return Ok(());
            }
            let set = set.full_mut()?;
            let tables = set.mutable_tables("add")?;
            let (_, inserted) = table!(&mut *tables, t => t.store_borrowed::<false>(key, ()))?;
            if inserted && matches!(tables, Tables::Str(_)) {
                set.string_lengths |= Set::length_bit((&*(key as *const Str)).len());
            }
            Ok(())
        })
    }
}
/// # Safety
/// Root the set and exact key. Missing is a no-op; removed owners drop afterward.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_discard(value: *const Object, key: Word) {
    // SAFETY: returned key owners remain independent of their former table slots.
    let removed = unsafe {
        object(value).0.with_mut(|s| {
            let set = s.set_mut();
            if let Some(table) = set.table.get_mut() {
                return table.mutable_tables("discard")?.remove(key);
            }
            // No cursor can observe the inline slots and neither key owns an
            // allocation. Removing a missing or present integer is infallible.
            if let Some(i) = set.small[..set.len].iter().position(|k| k.0 == key) {
                set.len -= 1;
                set.small.swap(i, set.len);
            }
            Ok(None)
        })
    };
    if let Err(error) = removed {
        error.raise();
    }
}
/// # Safety
/// Root the set and release this internal cursor on every loop exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_set_iter(value: *const Object) -> *const Object {
    // SAFETY: generated code roots the exact set.
    crate::finish(unsafe { set_iter(value) }, std::ptr::null())
}

pub(super) unsafe fn set_iter(value: *const Object) -> Result<*const Object, Error> {
    // SAFETY: the caller supplies the exact set shape.
    unsafe {
        object(value).0.with(|s| s.set().full().map(|_| ()))?;
        Ok(new_iterator(value, IteratorKind::Set))
    }
}
/// Pull one owned item (two owned words in dictionary-items mode). Release
/// the Object storage borrow before a composed iterator can pull another cursor.
#[inline(always)]
pub(super) fn pull(cursor: &Object) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, Error> {
    pull_item::<false>(cursor)
}

/// Preserve a user __next__ method's own StopIteration when no default
/// was supplied. Ordinary loop pulls still consume it as exhaustion.
///
/// # Safety
/// Root a native cursor that yields exactly one word per successful pull.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cursor_next_required(cursor: *const Object) -> Word {
    // SAFETY: the caller keeps the cursor alive even if its callback reenters.
    match pull_item::<true>(unsafe { &*cursor }) {
        Ok(Some((item, value))) => {
            debug_assert!(value.is_none());
            item.into_word()
        }
        Ok(None) => Error::new(Kind::StopIteration, "").returning(0),
        Err(error) => error.returning(0),
    }
}

#[inline(always)]
fn pull_item<const REQUIRED: bool>(
    cursor: &Object,
) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, Error> {
    let mut adapter = None;
    // SAFETY: leaf cursor pulls cannot reenter. Only owners escape the borrow.
    let next = unsafe {
        cursor.0.with_mut(
            // Keep the leaf dispatch in its native caller, including the closure passed to StorageCell.
            #[inline(always)]
            |storage| match storage {
                Storage::IteratorAdapter(state) => {
                    adapter = Some(Rc::clone(state));
                    Ok(None)
                }
                Storage::File(file) => super::itertools::erased::next_line(file)
                    .map(|item| item.map(|line| (line, None))),
                Storage::IntegerAccumulate(scan) => Ok(scan.next().map(|item| (item, None))),
                Storage::Accumulate(scan) => scan.next().map(|item| item.map(|item| (item, None))),
                Storage::Repeat(iterator) => Ok(iterator.next().map(|value| (value, None))),
                Storage::PathIterator(iterator) => iterator.next().map(|path| {
                    // A non-null path transfers its owner to the caller of pull().
                    (!path.is_null())
                        .then(|| (OwnedWord::from_owned(path as Word, WordKind::new(5)), None))
                }),
                Storage::StringIterator(iterator) => Ok(iterator.next()),
                Storage::RegexIterator(iterator) => iterator.next::<false>(&mut 0),
                Storage::RegexPositionIterator(iterator, chars) => iterator.next::<true>(chars),
                Storage::LineIterator(iterator) => iterator.next(),
                Storage::SplitFields(iterator) => iterator.next(),
                Storage::BinaryFields(iterator) => iterator.next(),
                Storage::SortedSplitFields(iterator) => iterator.next(),
                Storage::MatchingFields(iterator) => iterator.next(),
                Storage::BytesIterator(iterator) => Ok(iterator.next()),
                Storage::DequeIterator(iterator) => iterator.next(),
                _ => storage
                    .mapping_iterator_mut()
                    .next()
                    .map_err(|error| Error::new(Kind::RuntimeError, error.message())),
            },
        )
    }?;
    match adapter {
        Some(adapter) => {
            let item =
                if REQUIRED && let super::itertools::Adapter::Record(record) = adapter.as_ref() {
                    record.pull(true)
                } else {
                    adapter.next()
                };
            item.map(|item| item.map(|item| (item, None)))
        }
        None => Ok(next),
    }
}

/// Transfers the next owned field. Zero indicates exhaustion or a pending error.
///
/// # Safety
/// The caller roots a single-byte split cursor and releases each returned field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_split_field_next(value: *const Object) -> Word {
    // SAFETY: the caller roots this cursor. Advancing one field cannot re-enter it.
    let next = unsafe {
        object(value).0.with_mut(|storage| match storage {
            Storage::SplitFields(fields) => fields.next(),
            Storage::BinaryFields(fields) => fields.next(),
            Storage::SortedSplitFields(fields) => fields.next(),
            _ => unreachable!("expected a split field iterator"),
        })
    };
    match next {
        Ok(Some((field, _))) => field.into_word(),
        Ok(None) => 0,
        Err(error) => {
            error.raise();
            0
        }
    }
}

/// # Safety
/// Root the cursor; output words are aligned, independent, outside runtime storage,
/// and contain no unconsumed owner. Only success writes them; keys/set/string mode
/// ignores value_out and permits null. Size errors install RuntimeError and return0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_mapping_iter_next(
    value: *const Object,
    key_out: *mut Word,
    value_out: *mut Word,
) -> u32 {
    // SAFETY: the caller roots an exact cursor.
    let next = match pull(unsafe { object(value) }) {
        Ok(next) => next,
        Err(error) => return error.returning(0),
    };
    let Some((key, item)) = next else {
        return 0;
    };
    // SAFETY: the caller provides writable output slots only for the selected mode.
    unsafe {
        key_out.write(key.into_word());
        if let Some(item) = item {
            value_out.write(item.into_word());
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{
        imre_error_pending, imre_error_take, imre_exception_matches, imre_exception_message,
    };
    use crate::objects::{imre_object_release, imre_seq_append, imre_seq_get_index, imre_seq_new};
    use crate::shared::Shared;
    use num_bigint::BigInt;

    fn integer(value: i64) -> Word {
        Int::small(value).unwrap().into_raw()
    }

    #[test]
    fn wide_integer_keys_agree_across_storage_and_row_widths() {
        use crate::prefix_words;
        for n in [
            i128::MIN,
            i128::from(i64::MIN),
            -(1 << 62) - 1,
            -(1 << 62),
            (1 << 62) - 1,
            1 << 62,
            i128::from(i64::MAX),
            1 << 63,
            i128::MAX,
        ] {
            let key = IntKey(Int::new(BigInt::from(n)));
            let extra = Int::new(BigInt::from(1) << 250);
            let mut rows = vec![Int::from(0)];
            prefix_words::extend(&mut rows, &[key.0.clone(), extra])
                .ok()
                .unwrap();
            assert!(rows[2].as_i128().is_none());
            for value in [prefix_words::scalar(n), rows[1].clone()] {
                assert_eq!(value.as_i128(), Some(n));
                let other = IntKey(value);
                assert!(key == other);
                assert_eq!(key.table_hash(), other.table_hash());
                assert_eq!(HASHER.hash_one(&key), HASHER.hash_one(&other));
            }
        }
    }

    #[test]
    fn document_map_replaces_in_place_and_releases_partial_results() {
        use crate::objects::json::readonly::document::Value;
        let first = Value::Null.object();
        let last = Value::Bool(true).object();
        let entries = || {
            [("a", &first), ("b", &first), ("a", &last)]
                .into_iter()
                .map(|(k, v)| Ok((StrOwner::new(Str::new(k)), v.clone())))
        };
        {
            let map = document_map(entries()).ok().expect("document dictionary");
            let pairs = Value::items(&map);
            assert_eq!(pairs.len(), 2);
            assert_eq!((pairs[0].0.as_str(), pairs[1].0.as_str()), ("a", "b"));
            assert!(Shared::ptr_eq(&pairs[0].1, &last));
            assert!(Shared::ptr_eq(&pairs[1].1, &first));
        }
        assert!(document_map(entries().chain([Err(Error::allocation())])).is_err());
        assert_eq!(Shared::strong_count(&first), 1);
        assert_eq!(Shared::strong_count(&last), 1);
    }

    #[test]
    fn counter_repr_propagates_writer_failures_and_preserves_ties() {
        struct Budget(usize);
        impl Write for Budget {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                self.0 = self.0.checked_sub(text.len()).ok_or(fmt::Error)?;
                Ok(())
            }
        }

        // SAFETY: the counter owns its table; all keys and counts are immediate integers.
        let counter = unsafe { crate::ObjectOwner::from_raw(imre_counter_new(2)) };
        for (key, count) in [(2, 7), (-8, -4), (1, 7)] {
            // SAFETY: the live counter owns exact immediate integer keys and counts.
            unsafe {
                imre_dict_set(
                    crate::ObjectOwner::as_ptr(&counter),
                    integer(key),
                    integer(count),
                )
            };
        }
        // SAFETY: this shared borrow does not mutate the rooted counter.
        unsafe {
            counter.0.with(|storage| {
                let mapping = storage.dictionary();
                let expected = "Counter({2: 7, 1: 7, -8: -4})";
                for budget in 0..expected.len() {
                    assert!(mapping.write_counter_repr(&mut Budget(budget)).is_err());
                }
                let mut text = String::new();
                mapping.write_counter_repr(&mut text).unwrap();
                assert_eq!(text, expected);
            })
        };
    }

    #[test]
    fn mutable_record_keys_compare_and_hash_by_their_allocation() {
        use crate::objects::records::{
            RecordDescriptor, RecordField, RecordSemantics, imre_record_new,
        };

        let field = RecordField {
            name: b"x".as_ptr(),
            name_len: 1,
            flags: 1,
        };
        let semantics = RecordSemantics {
            kind: 0,
            flags: 1 << 15,
            name: std::ptr::null(),
            name_len: 0,
            qualified_name: std::ptr::null(),
            qualified_name_len: 0,
            fields: &field,
        };
        let kinds = [2];
        let layout = RecordDescriptor {
            length: 1,
            kinds: kinds.as_ptr(),
            semantics: &semantics,
        };
        // SAFETY: two independent, rooted allocations containing immediate
        // integers. Both key owners drop before their immutable metadata.
        unsafe {
            let a = TupleKey(imre_record_new(&layout));
            let b = TupleKey(imre_record_new(&layout));
            a.0.cast_mut().write(integer(3));
            b.0.cast_mut().write(integer(3));
            let saved = a.clone();
            assert!(matches!(a.try_eq(&b), Ok(false)));
            let Ok(hash) = a.try_hash() else {
                panic!("identity hashing failed")
            };
            a.0.cast_mut().write(integer(9));
            assert!(matches!(saved.try_hash(), Ok(after) if after == hash));
            assert!(matches!(a.try_eq(&saved), Ok(true)));
        }
    }

    #[test]
    fn equal_tuples_with_independent_descriptors_share_a_table_hash() {
        fn fresh() -> TupleKey {
            // SAFETY: each field is an immediate integer with no borrowed owner.
            let fields = [1, 7, -3].map(|n| unsafe { WordKind::new(2).acquire(integer(n)) });
            let Ok(owner) = crate::objects::records::tuples::tuple_from_words(fields.into_iter())
            else {
                panic!("tuple allocation failed")
            };
            TupleKey(owner.into_word() as *const Word)
        }
        let left = fresh();
        let right = fresh();
        assert_ne!(left.0, right.0);
        assert!(matches!(left.try_eq(&right), Ok(true)));
        let Ok(hash) = left.try_hash() else {
            panic!("tuple hashing failed")
        };
        assert!(matches!(right.try_hash(), Ok(other) if hash == other));
    }

    #[test]
    fn deeply_nested_tuple_keys_hash_every_field_in_order() {
        use crate::objects::records::{
            RecordDescriptor, RecordSemantics, imre_record_new, imre_record_release,
        };
        use std::hash::DefaultHasher;

        let semantics = RecordSemantics {
            kind: 1,
            flags: 3,
            name: std::ptr::null(),
            name_len: 0,
            qualified_name: std::ptr::null(),
            qualified_name_len: 0,
            fields: std::ptr::null(),
        };
        let kinds = [6 | NULLABLE, 2];
        let layout = RecordDescriptor {
            length: 2,
            kinds: kinds.as_ptr(),
            semantics: &semantics,
        };
        let mut expected = DefaultHasher::new();
        let mut observed = DefaultHasher::new();
        // SAFETY: each tuple transfers its child owner to the next tuple. The
        // leaf's nullable child is zero, and the metadata outlives the whole key.
        unsafe {
            let mut key = imre_record_new(&layout);
            key.add(1).write(integer(7));
            for i in 0..20_000 {
                let parent = imre_record_new(&layout);
                parent.write(key as Word);
                parent.add(1).write(integer(i));
                key = parent;
                layout.len().hash(&mut expected);
                true.hash(&mut expected);
            }
            layout.len().hash(&mut expected);
            false.hash(&mut expected);
            IntKey::borrow(integer(7)).hash(&mut expected);
            for i in 0..20_000 {
                IntKey::borrow(integer(i)).hash(&mut expected);
            }
            assert!(hash_tuple(key, &mut observed).is_ok());
            imre_record_release(key);
        }
        assert_eq!(observed.finish(), expected.finish());
    }

    #[test]
    fn refused_table_reservation_preserves_entries_and_allows_retry() {
        let mut table = Table::<Word, ()>::new();
        assert!(table.insert(7, ()).is_ok());
        assert!(table.reserve(usize::MAX).is_err());
        assert_eq!(table.position(HASHER.hash_one(7 as Word), &7), Some(0));
        assert!(table.insert(8, ()).is_ok());
        assert_eq!(table.index.len(), 2);
    }

    #[test]
    fn unordered_integer_keys_recover_a_dense_index_and_copy_without_gaps() {
        let key = |n| IntKey(Int::small(n).unwrap());
        let mut source = Table::new();
        for i in [0, 1, 127].into_iter().chain(2..127) {
            assert!(source.insert(key(i), i).is_ok());
        }
        assert!(source.has_only_prefix());
        assert!(source.remove(&key(1)).is_ok());
        let mut set = Table::new();
        assert!(source.copy_keys(&mut set).is_ok());
        assert!(set.has_only_prefix());
        assert_eq!(set.len(), 127);
        assert_eq!(set.prefix_position(key(1).word()), None);
        assert_eq!(set.prefix_position(key(127).word()), Some(1));
        assert!(set.insert(key(1), ()).is_ok());
        assert_eq!(set.prefix_position(key(1).word()), Some(127));
        assert_eq!(source.prefix_position(key(1).word()), None);
        let mut copy = Table::new();
        assert!(set.copy_keys(&mut copy).is_ok());
        while copy.len() > 16 {
            copy.pop_last();
        }
        assert!(copy.prefix.copy_dense(16).is_none());
        assert_eq!(set.len(), 128);
        assert_eq!(set.prefix_position(key(1).word()), Some(127));
    }

    #[test]
    fn range_index_survives_extreme_strides_and_popitem() {
        let key = |n| IntKey(Int::small(n).unwrap());
        for (a, b) in [
            (crate::MIN_SMALL, crate::MAX_SMALL),
            (crate::MAX_SMALL, crate::MIN_SMALL),
        ] {
            let mut table = Table::new();
            for n in [a, b, a] {
                assert!(table.insert(key(n), n).is_ok());
            }
            assert_eq!(table.len(), 2);
            assert!(table.index.is_empty());
            assert_eq!(table.prefix_position(key(a).word()), Some(0));
            assert_eq!(table.prefix_position(key(b).word()), Some(1));
            assert!(matches!(table.remove(&key(0)), Ok(None)));
            assert_eq!(table.pop_last().unwrap().1, b);
            assert!(table.insert(key(0), 10).is_ok());
            assert!(table.has_only_prefix());
            assert_eq!(table.prefix_position(key(0).word()), Some(1));
            assert!(table.reserve(usize::MAX).is_err());
            assert!(table.has_only_prefix());
            assert!(table.insert(key(b), 20).is_ok());
            assert_eq!(table.index.len(), 3);
            assert!(matches!(table.insert(key(a), 30), Ok(Some((_, old))) if old == a));
        }
    }

    #[test]
    fn wide_permutations_require_distinct_residues_even_beyond_the_sample() {
        let keys = (0..512).map(|i| Int::from((i * 101_i64) ^ 61).0);
        let prefix = Prefix::direct(keys.clone(), 512).unwrap();
        for (i, word) in keys.clone().enumerate() {
            assert_eq!(prefix.position(word), Some(i));
        }
        let conflict = keys.clone().next().unwrap() + (4096 << 1);
        assert!(Prefix::direct(keys.chain([conflict]), 513).is_none());
    }

    #[test]
    fn compacted_permutation_reuses_slots_and_checks_full_keys() {
        let key = |i: i64| IntKey(Int::from((i ^ 7) - 300));
        let mut table = Table::new();
        for i in 0..255 {
            assert!(table.insert(key(i), i).is_ok());
        }
        for i in 0..128 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(e)) if e.value == i));
        }
        let Locator::Direct(slots) = &table.prefix.locator else {
            panic!("the permuted integer keys fit a direct index");
        };
        let (address, size) = (slots.as_ptr(), slots.len());
        for i in 128..382 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(e)) if e.value == i));
            assert!(table.insert(key(i + 127), i + 127).is_ok());
        }
        assert!(matches!(&table.prefix.locator, Locator::Direct(s) if s.as_ptr() == address));
        assert!(table.index.is_empty());

        let conflict = key(382 + size as i64);
        assert!(table.prefix_position(conflict.word()).is_none());
        assert!(matches!(table.insert(conflict.clone(), -1), Ok(None)));
        assert_eq!(table.index.len(), 1);
        assert_eq!(table.entries.last().unwrap().as_ref().unwrap().value, -1);
        assert!(matches!(table.remove(&conflict), Ok(Some(e)) if e.value == -1));
        for i in 382..500 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(e)) if e.value == i));
        }
        if let Locator::Direct(slots) = &table.prefix.locator {
            assert!(slots.len() < size);
        }
        for i in 500..509 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(e)) if e.value == i));
        }
        assert_eq!(table.len(), 0);
    }

    #[test]
    fn sparse_gaps_in_a_progression_preserve_insertion_order() {
        for step in [1, -3] {
            let key = |i: i64| IntKey(Int::from(step * i));
            let mut table = Table::new();
            for i in (0..126).chain(128..132) {
                assert!(table.insert(key(i), i).is_ok());
            }
            assert_eq!(table.prefix.live, 130);
            assert!(table.index.is_empty());
            assert_eq!(table.prefix_position(key(126).word()), None);
            assert_eq!(table.prefix_position(key(130).word()), Some(128));
            // An absent earlier key and a colliding residue both append last.
            for i in [126, 256] {
                assert!(table.insert(key(i), i).is_ok());
                assert_eq!(table.entries.len(), 131);
                assert_eq!(table.pop_last().unwrap().1, i);
            }
            for i in [131, 130, 129, 128, 125] {
                assert_eq!(table.pop_last().unwrap().1, i);
            }
        }
    }

    #[test]
    fn compaction_rehashes_fragmented_prefix_and_recovers_surviving_stride() {
        let key = |i: i64| IntKey(Int::from(i));
        let mut table = Table::new();
        for i in (0..128).chain([-1024]) {
            assert!(table.insert(key(i), i).is_ok());
        }
        let cursor = table.iterator_position();
        cursor.set(108);
        assert_eq!(table.index.len(), 1);
        for i in 10..75 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(_))));
        }
        assert_eq!(table.prefix.live, 10);
        assert_eq!(table.index.len(), 54);
        assert_eq!(cursor.get(), 43);
        for i in [-1024].into_iter().chain(0..10).chain(75..97) {
            assert!(matches!(table.remove(&key(i)), Ok(Some(_))));
        }
        assert_eq!(cursor.get(), 11);
        assert!(table.has_only_prefix());
        assert_eq!(table.index.len(), 0);
        for i in 97..128 {
            assert_eq!(
                table.prefix_position(key(i).word()),
                Some((i - 97) as usize)
            );
        }
    }

    #[test]
    fn strided_window_needs_no_buckets_even_when_the_first_slot_is_vacant() {
        let key = |i: i64| IntKey(Int::from(1000 - 7 * i));
        let mut table = Table::new();
        for i in 0..4 {
            assert!(table.insert(key(i), i).is_ok());
        }
        for i in 0..1024 {
            assert!(matches!(table.remove(&key(i)), Ok(Some(entry)) if entry.value == i));
            assert!(table.insert(key(i + 4), i + 4).is_ok());
            assert_eq!(table.len(), 4);
            assert_eq!(table.index.capacity(), 0);
            assert!(table.entries.len() <= 32);
        }
    }

    #[test]
    fn range_reinsertion_indexes_only_the_tail_without_moving_live_cursors() {
        let mut table = Table::new();
        let key = |i: i64| IntKey(Int::from(25 - i * 3));
        for i in 0..100 {
            assert!(table.insert(key(i), i).is_ok());
        }
        assert!(table.has_only_prefix());
        assert_eq!(table.index.capacity(), 0);
        assert!(!table.needs_compaction());
        let cursor = table.iterator_position();
        cursor.set(8);
        for _ in 0..4 {
            assert!(matches!(table.remove(&key(8)), Ok(Some(_))));
            assert!(table.insert(key(8), 8).is_ok());
            assert!(!table.has_only_prefix());
            assert_eq!(table.len(), 100);
            assert_eq!(table.prefix.live, 99);
            assert_eq!(table.index.len(), 1);
            assert_eq!(cursor.get(), 8);
            assert_eq!(table.next(cursor.get()).unwrap().2, 9);
        }
    }

    #[test]
    fn fill_only_reserved_empty_ranges_without_touching_owners() {
        use super::accumulate::imre_dict_fill_range;
        for first in [-(1i64 << 62), -12, (1i64 << 62) - 33] {
            for constant in [0, integer(-91)] {
                let dictionary = imre_dict_new(2, 2);
                // SAFETY: this dictionary and all immediate integers remain
                // live and exclusive to this iteration.
                unsafe {
                    let fill = |start: i64, stop: i64| {
                        imre_dict_fill_range(dictionary, integer(start), integer(stop), constant)
                    };
                    assert_eq!(fill(first, first + 32), 0);
                    imre_dict_reserve_range(
                        dictionary,
                        integer(first),
                        integer(first + 32),
                        integer(1),
                    );
                    assert_eq!(fill(first + 32, first), 0);
                    assert_eq!(fill(first, first + 32), integer(first + 32));
                    assert_eq!(fill(first, first + 16), 0);
                    for i in first..first + 32 {
                        let expected = if constant == 0 { integer(i) } else { constant };
                        assert_eq!(imre_dict_get(dictionary, integer(i)), expected);
                    }
                    imre_dict_set(dictionary, integer(first), integer(11));
                    assert_eq!(imre_dict_get(dictionary, integer(first)), integer(11));
                    imre_object_release(dictionary);
                }
            }
        }
    }

    #[test]
    fn replacing_range_keys_can_append_without_relocating_the_prefix() {
        use super::accumulate::imre_dict_fill_range;
        let dict = imre_dict_new(2, 2);
        // SAFETY: all operands are tagged integers. The dictionary stays
        // rooted across the fill, edits and capacity checks.
        unsafe {
            let capacity = || {
                object(dict).0.with(|s| {
                    let Tables::Int(table) = &s.dictionary().tables else {
                        unreachable!()
                    };
                    table.entries.capacity()
                })
            };
            imre_dict_reserve_range(dict, integer(0), integer(1024), integer(1));
            let initial = capacity();
            assert_eq!(
                imre_dict_fill_range(dict, integer(0), integer(1024), 0),
                integer(1024)
            );
            for key in 0..32 {
                let value = imre_dict_pop(dict, integer(key), 0, 1);
                assert_eq!(value, integer(key));
                imre_dict_set(dict, integer(-key - 1), value);
            }
            assert_eq!(capacity(), initial);
            assert_eq!(imre_dict_get(dict, integer(1023)), integer(1023));
            assert_eq!(imre_dict_get(dict, integer(-32)), integer(31));
            imre_object_release(dict);
        }
    }

    #[test]
    fn range_hints_only_reserve_fresh_integer_tables() {
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: handles and operands stay rooted during every reservation.
        unsafe {
            let capacity = || {
                object(dictionary).0.with(|s| {
                    let Tables::Int(table) = &s.dictionary().tables else {
                        unreachable!()
                    };
                    table.entries.capacity()
                })
            };
            let wide = Int::new(BigInt::from(1_u128 << 100));
            imre_dict_reserve_range(std::ptr::null(), integer(0), integer(64), integer(1));
            imre_dict_reserve_range(dictionary, integer(0), wide.0, integer(1));
            for step in [-1, 0, 10] {
                imre_dict_reserve_range(dictionary, integer(0), integer(64), integer(step));
            }
            assert_eq!(capacity(), 0);
            imre_dict_reserve_range(dictionary, integer(63), integer(0), integer(-2));
            let initial = capacity();
            assert!(initial >= 32);
            imre_dict_set(dictionary, integer(7), integer(9));
            imre_dict_reserve_range(dictionary, integer(0), integer(128), integer(1));
            assert_eq!(capacity(), initial);
            assert_eq!(imre_dict_get(dictionary, integer(7)), integer(9));
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn bounded_integer_cache_indexes_before_eviction() {
        let mut cache = FunctionCache::new(2, 2);
        // SAFETY: all keys and values are immediate integers in a private cache.
        unsafe {
            for n in 0..2 {
                assert!(matches!(cache.insert(integer(n), integer(n), 2), Ok(None)));
            }
            cache.table.0.with(|s| {
                let Tables::Int(table) = &s.dictionary().tables else {
                    unreachable!();
                };
                assert_eq!(table.index.len(), 2);
            });
            let Ok(Some((oldest, _))) = cache.insert(integer(2), integer(2), 2) else {
                panic!("expected eviction");
            };
            assert_eq!(oldest.word, integer(0));
        }
    }

    #[test]
    fn cache_eviction_keeps_lru_order_across_compaction() {
        let mut table = Table::<Word, ()>::new();
        for key in 0..2 {
            assert!(table.insert_absent(HASHER.hash_one(key), key, ()).is_ok());
        }
        for key in 2..256 {
            // SAFETY: enum tags are immediate scalar keys.
            assert!(matches!(unsafe { table.promote(0) }, Ok(true)));
            assert!(table.insert_absent(HASHER.hash_one(key), key, ()).is_ok());
            let oldest = table.eviction_key();
            assert_eq!(oldest.word, key - 1);
            assert!(matches!(table.remove(&oldest.word), Ok(Some(_))));
        }
    }

    #[test]
    fn cached_hash_collisions_preserve_keys_across_growth_and_compaction() {
        // Force every key into one full-hash collision, including during transfer
        // between independently allocated tables. Keys still compare by value.
        let mut source = Table::<Word, ()>::new();
        let mut result = Table::<Word, ()>::new();
        for key in 1..90 {
            assert!(source.insert_absent(42, key, ()).is_ok());
        }
        assert!(source.copy_keys(&mut result).is_ok());
        assert!(source.copy_keys(&mut result).is_ok());
        assert_eq!(result.index.len(), 89);
        for key in 1..70 {
            let position = source.position(42, &key).unwrap();
            let slot = source.index.find_entry(42, |&i| i == position).unwrap();
            slot.remove();
            source.entries[position].take();
        }
        source.compact();
        for (index, key) in (70..90).enumerate() {
            assert_eq!(source.position(42, &key), Some(index));
            assert!(result.position(42, &key).is_some());
        }
        assert!(source.position(42, &69).is_none());
        for key in (70..90).rev() {
            assert_eq!(source.pop_last().unwrap().0.word, key);
            assert!(source.position(42, &key).is_none());
        }
        assert!(source.pop_last().is_none());
    }

    #[test]
    fn key_union_keeps_the_original_path_and_subscription_keeps_its_list() {
        // SAFETY: both inputs and every returned owner have their exact ABI type.
        unsafe {
            let [original, equal] = ["./a/", "a"].map(|spelling| {
                let text = StrOwner::new(Str::new(spelling));
                crate::ObjectOwner::from_raw(super::super::paths::imre_path_new(StrOwner::as_ptr(
                    &text,
                )))
            });
            let weak = crate::ObjectOwner::downgrade(&original);
            let mapping = crate::ObjectOwner::from_raw(imre_default_list_dict_new(5, 3));
            let dict = crate::ObjectOwner::as_ptr(&mapping);
            let list = crate::ObjectOwner::from_raw(imre_dict_get(
                dict,
                crate::ObjectOwner::as_ptr(&original) as Word,
            ) as *const Object);
            let again = crate::ObjectOwner::from_raw(imre_dict_get(
                dict,
                crate::ObjectOwner::as_ptr(&equal) as Word,
            ) as *const Object);
            assert!(crate::ObjectOwner::ptr_eq(&list, &again));
            assert_eq!(crate::ObjectOwner::strong_count(&equal), 1);
            let keys = crate::ObjectOwner::from_raw(imre_key_union(dict, dict));
            drop(original);
            drop(mapping);
            drop(again);
            assert_eq!(crate::ObjectOwner::strong_count(&list), 1);
            assert!(weak.upgrade().is_some());
            assert_eq!(
                imre_set_contains(
                    crate::ObjectOwner::as_ptr(&keys),
                    crate::ObjectOwner::as_ptr(&equal) as Word
                ),
                1
            );
            drop(keys);
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn validated_bytes_gather_matches_text_for_ascii_and_unicode() {
        // SAFETY: each byte buffer is validated while rooted and immutable; the
        // exact dictionary and result owners remain live throughout each use.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let pointer = crate::ObjectOwner::as_ptr(&dictionary);
            for (index, key) in ["a", "é", "😺"].into_iter().enumerate() {
                let key = StrOwner::new(Str::new(key));
                imre_dict_set(
                    pointer,
                    StrOwner::as_ptr(&key) as Word,
                    integer(index as i64),
                );
            }
            for source in ["", "aaa", "aaé😺"] {
                let text = Str::new(source);
                let bytes = crate::BytesOwner::new(source.as_bytes().to_vec());
                let validated =
                    crate::BytesOwner::from_raw(super::super::bytes::imre_bytes_validate_utf8(
                        crate::BytesOwner::as_ptr(&bytes),
                    ));
                let from_text =
                    crate::ListOwner::from_raw(imre_dict_gather_str_int(&text, pointer));
                let from_bytes = crate::ListOwner::from_raw(imre_dict_gather_bytes_int(
                    crate::BytesOwner::as_ptr(&validated),
                    pointer,
                ));
                let words = |list: &List| {
                    list.0
                        .with(|values| values.iter().map(|value| value.0).collect::<Vec<_>>())
                };
                assert_eq!(words(&from_bytes), words(&from_text));
                assert_eq!(crate::BytesOwner::strong_count(&bytes), 2);
            }
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn character_gather_observes_mutations_and_exact_unicode_keys() {
        // SAFETY: constructors transfer ownership, and all exact string
        // and dictionary inputs remain rooted through each gather/mutation.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let pointer = crate::ObjectOwner::as_ptr(&dictionary);
            let keys = ["a", "é", "\u{301}", "😺", "\0", "\u{7f}", "\u{80}"]
                .map(|key| StrOwner::new(Str::new(key)));
            for (index, key) in keys.iter().enumerate() {
                imre_dict_set(
                    pointer,
                    StrOwner::as_ptr(key) as Word,
                    integer(index as i64),
                );
            }
            let text = Str::new("aaé\u{301}😺\0a\u{7f}\u{80}");
            let gathered = crate::ListOwner::from_raw(imre_dict_gather_str_int(&text, pointer));
            let values = gathered.0.with(|values| {
                values
                    .iter()
                    .map(|value| value.as_small().unwrap())
                    .collect::<Vec<_>>()
            });
            assert_eq!(values, [0, 0, 1, 2, 3, 4, 0, 5, 6]);
            let ascii_edges = crate::ListOwner::from_raw(imre_dict_gather_str_int(
                &Str::new("\0\u{7f}"),
                pointer,
            ));
            ascii_edges.0.with(|values| {
                assert_eq!(values[0].as_small(), Some(4));
                assert_eq!(values[1].as_small(), Some(5));
            });
            let alias = dictionary.clone();
            imre_dict_set(
                crate::ObjectOwner::as_ptr(&alias),
                StrOwner::as_ptr(&keys[0]) as Word,
                integer(-7),
            );
            let changed =
                crate::ListOwner::from_raw(imre_dict_gather_str_int(&Str::new("aaa"), pointer));
            changed.0.with(|values| {
                assert!(values.iter().all(|value| value.as_small() == Some(-7)));
            });
            imre_dict_delete(pointer, StrOwner::as_ptr(&keys[0]) as Word);
            assert!(imre_dict_gather_str_int(&Str::new("a"), pointer).is_null());
            let error = crate::ObjectOwner::from_raw(imre_error_take());
            assert_eq!(
                imre_exception_matches(crate::ObjectOwner::as_ptr(&error), Kind::KeyError as u32),
                1
            );
            let message =
                StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
            assert_eq!(message.as_str(), "'a'");
            imre_dict_set(pointer, StrOwner::as_ptr(&keys[0]) as Word, integer(29));
            let restored =
                crate::ListOwner::from_raw(imre_dict_gather_str_int(&Str::new("a"), pointer));
            restored
                .0
                .with(|values| assert_eq!(values[0].as_small(), Some(29)));
            let empty =
                crate::ListOwner::from_raw(imre_dict_gather_str_int(&Str::new(""), pointer));
            empty.0.with(|values| assert!(values.is_empty()));
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn gathered_i32_values_observe_replacement_and_list_aliases() {
        // SAFETY: every native call receives rooted handles on this thread.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let mapping = crate::ObjectOwner::as_ptr(&dictionary);
            let key = StrOwner::new(Str::new("a"));
            let key_word = StrOwner::as_ptr(&key) as Word;
            let text = Str::new("aaaa");
            let gather = || crate::ListOwner::from_raw(imre_dict_gather_str_int(&text, mapping));
            let accepts_i32 =
                |list| crate::imre_list_all_i32(list, integer(0), integer(4), integer(1));
            for value in [
                i64::from(i32::MAX) + 1,
                i64::from(i32::MAX),
                i64::from(i32::MIN) - 1,
                i64::from(i32::MIN),
            ] {
                imre_dict_set(mapping, key_word, integer(value));
                let list = gather();
                assert_eq!(
                    accepts_i32(crate::ListOwner::as_ptr(&list)),
                    u32::from(i32::try_from(value).is_ok())
                );
            }
            let list = gather();
            let alias = list.clone();
            let big = crate::wide_owner(BigInt::from(1_u128 << 120));
            let weak = Shared::downgrade(&big);
            assert_eq!(
                crate::imre_list_set_index(
                    crate::ListOwner::as_ptr(&alias),
                    0,
                    Shared::as_ptr(&big) as Word
                ),
                1
            );
            drop(big);
            assert_eq!(accepts_i32(crate::ListOwner::as_ptr(&list)), 0);
            drop(alias);
            crate::imre_list_release(crate::ListOwner::into_raw(list));
            assert_eq!(weak.strong_count(), 0);
        }
    }

    #[test]
    fn character_gather_owns_big_integers_and_releases_partial_results() {
        let integer = crate::wide_owner(BigInt::from(1_u128 << 120));
        let weak = Shared::downgrade(&integer);
        // SAFETY: dictionary/text handles are exact and rooted. A successful
        // gather transfers one list owner; each failed gather transfers none.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let key = StrOwner::new(Str::new("a"));
            imre_dict_set(
                crate::ObjectOwner::as_ptr(&dictionary),
                StrOwner::as_ptr(&key) as Word,
                Shared::as_ptr(&integer) as Word,
            );
            drop(integer);
            assert_eq!(weak.strong_count(), 1);
            for (text, expected) in [
                ("aa😺z", "'😺'"),
                ("aa\0z", "'\\x00'"),
                ("aa\u{301}z", "'́'"),
            ] {
                let result = imre_dict_gather_str_int(
                    &Str::new(text),
                    crate::ObjectOwner::as_ptr(&dictionary),
                );
                assert!(result.is_null());
                assert_eq!(weak.strong_count(), 1);
                assert_eq!(imre_error_pending(), 1);
                let error = crate::ObjectOwner::from_raw(imre_error_take());
                assert_eq!(
                    imre_exception_matches(
                        crate::ObjectOwner::as_ptr(&error),
                        Kind::KeyError as u32
                    ),
                    1
                );
                let message =
                    StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
                assert_eq!(message.as_str(), expected);
            }
            let gathered = crate::ListOwner::from_raw(imre_dict_gather_str_int(
                &Str::new("aaa"),
                crate::ObjectOwner::as_ptr(&dictionary),
            ));
            assert_eq!(weak.strong_count(), 4);
            imre_dict_set(
                crate::ObjectOwner::as_ptr(&dictionary),
                StrOwner::as_ptr(&key) as Word,
                Int::from_usize(7).into_raw(),
            );
            assert_eq!(weak.strong_count(), 3);
            let replaced = crate::ListOwner::from_raw(imre_dict_gather_str_int(
                &Str::new("aaa"),
                crate::ObjectOwner::as_ptr(&dictionary),
            ));
            replaced.0.with(|values| {
                assert!(values.iter().all(|value| value.as_small() == Some(7)));
            });
            drop(dictionary);
            assert_eq!(weak.strong_count(), 3);
            gathered.0.with(|values| {
                assert_eq!(values.len(), 3);
                assert!(
                    values
                        .iter()
                        .all(|value| value.big().as_ref() == &BigInt::from(1_u128 << 120))
                );
            });
            drop(gathered);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn character_gather_tracks_heap_value_transitions_in_its_ascii_cache() {
        let large = crate::wide_owner(BigInt::from(1_u128 << 120));
        let heap_word = Shared::as_ptr(&large) as Word;
        // SAFETY: every key/value remains rooted, and successful results and
        // pending failures each transfer exactly one owner to Rc.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let pointer = crate::ObjectOwner::as_ptr(&dictionary);
            let keys = ["a", "b", "é"].map(|key| StrOwner::new(Str::new(key)));
            let count = || {
                dictionary
                    .0
                    .with(|storage| storage.dictionary().ascii_int.as_ref().unwrap().heap_values)
            };
            assert!(imre_dict_gather_str_int(&Str::new("a"), pointer).is_null());
            drop(crate::ObjectOwner::from_raw(imre_error_take()));
            assert_eq!(count(), 0);
            for (key, word, expected) in [
                (0, heap_word, 1),
                (0, heap_word, 1),
                (1, heap_word, 2),
                (0, integer(0), 1),
                (2, heap_word, 1),
            ] {
                imre_dict_set(pointer, StrOwner::as_ptr(&keys[key]) as Word, word);
                assert_eq!(count(), expected);
                let before = Shared::strong_count(&large);
                let gathered = crate::ListOwner::from_raw(imre_dict_gather_str_int(
                    StrOwner::as_ptr(&keys[key]),
                    pointer,
                ));
                assert_eq!(
                    Shared::strong_count(&large),
                    before + usize::from(word == heap_word)
                );
                gathered.0.with(|values| assert_eq!(values[0].0, word));
                drop(gathered);
                assert_eq!(Shared::strong_count(&large), before);
            }
            imre_dict_delete(pointer, StrOwner::as_ptr(&keys[1]) as Word);
            assert_eq!(count(), 0);
            imre_dict_set(pointer, StrOwner::as_ptr(&keys[1]) as Word, heap_word);
            assert_eq!(count(), 1);
            imre_dict_delete(pointer, StrOwner::as_ptr(&keys[1]) as Word);
            assert_eq!(count(), 0);
            assert!(imre_dict_gather_str_int(&Str::new("aa\0z"), pointer).is_null());
            let error = crate::ObjectOwner::from_raw(imre_error_take());
            let message =
                StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
            assert_eq!(message.as_str(), "'\\x00'");
        }
        assert_eq!(Shared::strong_count(&large), 1);
        assert_eq!(imre_error_pending(), 0);
    }

    unsafe fn collect_keys(iterator: *const Object) -> Vec<i64> {
        let mut values = Vec::new();
        let mut word = 0;
        // SAFETY: the caller roots a keys iterator for integer keys; every
        // successful output is consumed before its stack slot is reused.
        unsafe {
            while imre_mapping_iter_next(iterator, &mut word, std::ptr::null_mut()) != 0 {
                values.push(Int(word).as_small().unwrap());
            }
        }
        values
    }

    unsafe fn step(
        iterator: *const Object,
    ) -> Result<Option<(OwnedWord, Option<OwnedWord>)>, IterationError> {
        // SAFETY: the caller roots the iterator; the result contains only owned values.
        unsafe {
            object(iterator)
                .0
                .with_mut(|storage| storage.mapping_iterator_mut().next())
        }
    }

    #[test]
    fn keys_use_scalar_equality_across_allocations_and_unicode_forms() {
        let dictionary = imre_dict_new(2, 2);
        let values = [
            BigInt::from(crate::MIN_SMALL),
            BigInt::from(-1),
            BigInt::from(0),
            BigInt::from(crate::MAX_SMALL),
            BigInt::from(1_u128 << 100),
            -BigInt::from(1_u128 << 100),
        ];
        // SAFETY: each key remains rooted through its call and each owned result
        // is consumed with its declared representation.
        unsafe {
            for (index, value) in values.iter().enumerate() {
                let key = Int::new(value.clone());
                imre_dict_set(dictionary, key.0, integer(index as i64));
            }
            for (index, value) in values.iter().enumerate() {
                let equal_key = Int::new(value.clone());
                assert_eq!(imre_dict_contains(dictionary, equal_key.0), 1);
                assert_eq!(
                    Int(imre_dict_get(dictionary, equal_key.0)).as_small(),
                    Some(index as i64)
                );
            }
            assert_eq!(Int(imre_dict_len(dictionary)).as_small(), Some(6));
            imre_object_release(dictionary);
        }

        let dictionary = imre_dict_new(3, 2);
        let texts = ["é", "e\u{301}", "name\0suffix", "😺"];
        // SAFETY: independent string owners have equal values without sharing an
        // allocation; exact UTF-8 equality does not normalize Unicode forms.
        unsafe {
            for (index, text) in texts.iter().enumerate() {
                let key = StrOwner::new(Str::from(*text));
                imre_dict_set(
                    dictionary,
                    StrOwner::as_ptr(&key) as Word,
                    integer(index as i64),
                );
            }
            for (index, text) in texts.iter().enumerate() {
                let key = StrOwner::new(Str::from(*text));
                assert_eq!(
                    Int(imre_dict_get(dictionary, StrOwner::as_ptr(&key) as Word)).as_small(),
                    Some(index as i64)
                );
            }
            assert_eq!(Int(imre_dict_len(dictionary)).as_small(), Some(4));
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn mixed_integer_keys_keep_order_through_growth_and_sliding_deletions() {
        fn key(i: i64) -> Int {
            let n = (i ^ 85) - 1024;
            match i % 3 {
                0 => Int::new(BigInt::from(n) << 100),
                1 => Int::from(n),
                _ => Int::from(n << 40),
            }
        }
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: the dictionary holds integer keys and values. Heap keys stay
        // rooted through each call, and pop transfers an immediate value.
        unsafe {
            for i in 0..2048 {
                if i >= 256 {
                    let old = i - 256;
                    assert_eq!(imre_dict_pop(dictionary, key(old).0, 0, 1), integer(old));
                }
                imre_dict_set(dictionary, key(i).0, integer(i));
                assert_eq!(
                    imre_dict_setdefault(dictionary, key(i).0, integer(-1)),
                    integer(i)
                );
            }
            object(dictionary).0.with(|storage| {
                let mapping = storage.dictionary();
                assert_eq!(mapping.tables.len(), 256);
                let mut cursor = 0;
                for i in 1792..2048 {
                    let (next, stored, value) = mapping.tables.next(cursor).unwrap();
                    assert!(*IntKey::borrow(stored.word) == IntKey(key(i)));
                    assert_eq!(value, integer(i));
                    cursor = next;
                }
            });
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn replacement_acquires_sole_owners_and_reclaims_deleted_keys() {
        let key = crate::wide_owner(BigInt::from(1_u128 << 120));
        let value = crate::wide_owner(BigInt::from(1_u128 << 100));
        let key_weak = Shared::downgrade(&key);
        let value_weak = Shared::downgrade(&value);
        let (key_word, value_word) = (Shared::as_ptr(&key) as Word, Shared::as_ptr(&value) as Word);
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: the dictionary roots its existing key/value during self-assignment;
        // the equal deletion key is independently owned. Snapshots are consumed once.
        unsafe {
            imre_dict_set(dictionary, key_word, value_word);
            drop((key, value));
            imre_dict_set(dictionary, key_word, value_word);
            assert_eq!(value_weak.strong_count(), 1);
            let saved = Int(imre_dict_get(dictionary, key_word));
            imre_dict_set(dictionary, key_word, integer(7));
            let equal_key = Int::new(BigInt::from(1_u128 << 120));
            imre_dict_delete(dictionary, equal_key.0);
            assert!(key_weak.upgrade().is_none());
            imre_object_release(dictionary);
            assert_eq!(saved.big().as_ref(), &BigInt::from(1_u128 << 100));
            drop(saved);
        }
        assert!(value_weak.upgrade().is_none());
    }

    #[test]
    fn popitem_transfers_both_owners_and_leaves_outputs_untouched_on_empty() {
        let key = StrOwner::new(Str::from("last"));
        let value = StrOwner::new(Str::from("value"));
        let weak = [StrOwner::downgrade(&key), StrOwner::downgrade(&value)];
        // SAFETY: the dictionary and both inputs are exact strings. Successful
        // output words are reclaimed once, after the dictionary is released.
        unsafe {
            let dictionary = crate::ObjectOwner::from_raw(imre_dict_new(3, 3));
            let pointer = crate::ObjectOwner::as_ptr(&dictionary);
            imre_dict_set(
                pointer,
                StrOwner::as_ptr(&key) as Word,
                StrOwner::as_ptr(&value) as Word,
            );
            drop((key, value));
            let (mut key, mut value) = (0, 0);
            imre_dict_popitem(pointer, &mut key, &mut value);
            let pair = (
                StrOwner::from_raw(key as *const Str),
                StrOwner::from_raw(value as *const Str),
            );
            let (mut key, mut value) = (15, 27);
            imre_dict_popitem(pointer, &mut key, &mut value);
            assert_eq!((key, value), (15, 27));
            let error = crate::ObjectOwner::from_raw(imre_error_take());
            assert_eq!(
                imre_exception_matches(crate::ObjectOwner::as_ptr(&error), Kind::KeyError as u32),
                1
            );
            let message =
                StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
            assert_eq!(message.as_str(), "'popitem(): dictionary is empty'");
            drop(dictionary);
            assert_eq!((pair.0.as_str(), pair.1.as_str()), ("last", "value"));
        }
        assert!(weak.iter().all(|owner| owner.upgrade().is_none()));
    }

    #[test]
    fn optional_and_scalar_out_words_distinguish_missing_from_none() {
        // SAFETY: each dictionary has the supplied primitive value representation;
        // output slots are independent stack words and contain no owned old value.
        unsafe {
            for (kind, stored, default) in [(0, 0, 0), (1, 1, 0), (261, 0, 0)] {
                let dictionary = imre_dict_new(2, kind);
                imre_dict_set(dictionary, integer(0), stored);
                let mut out = 73;
                assert_eq!(imre_dict_try_get(dictionary, integer(0), &mut out), 1);
                assert_eq!(out, stored);
                out = 73;
                assert_eq!(imre_dict_try_get(dictionary, integer(1), &mut out), 0);
                assert_eq!(out, 73);
                assert_eq!(
                    imre_dict_get_default(dictionary, integer(1), default),
                    default
                );
                imre_object_release(dictionary);
            }
        }

        let dictionary = imre_dict_new(2, 5);
        // SAFETY: the new field object is owned by this Rc and contains one Int;
        // the default result acquires ownership independently of that Rc.
        unsafe {
            let default = crate::ObjectOwner::from_raw(imre_seq_new(2));
            let weak = crate::ObjectOwner::downgrade(&default);
            imre_seq_append(crate::ObjectOwner::as_ptr(&default), integer(17), 2);
            let result = crate::ObjectOwner::from_raw(imre_dict_get_default(
                dictionary,
                integer(0),
                crate::ObjectOwner::as_ptr(&default) as Word,
            ) as *const Object);
            drop(default);
            imre_object_release(dictionary);
            assert_eq!(
                Int(imre_seq_get_index(crate::ObjectOwner::as_ptr(&result), 0)).as_small(),
                Some(17)
            );
            drop(result);
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn items_return_owned_snapshots_and_observe_later_value_updates() {
        // SAFETY: each constructor reference is transferred exactly once to Rc.
        let dictionary = unsafe { crate::ObjectOwner::from_raw(imre_dict_new(2, 3)) };
        let dictionary_weak = crate::ObjectOwner::downgrade(&dictionary);
        let original = StrOwner::new(Str::from("original"));
        let replacement = StrOwner::new(Str::from("replacement"));
        let original_weak = StrOwner::downgrade(&original);
        let replacement_weak = StrOwner::downgrade(&replacement);
        let pointer = crate::ObjectOwner::as_ptr(&dictionary);
        // SAFETY: item outputs are independent stack slots. The iterator roots
        // its owner after the external dictionary reference is released.
        unsafe {
            for key in [0, 1] {
                imre_dict_set(pointer, integer(key), StrOwner::as_ptr(&original) as Word);
            }
            let iterator = imre_dict_iter(pointer, 1);
            let (mut key, mut value) = (0, 0);
            assert_eq!(imre_mapping_iter_next(iterator, &mut key, &mut value), 1);
            assert_eq!(Int(key).as_small(), Some(0));
            let first = StrOwner::from_raw(value as *const Str);
            for key in [0, 1] {
                imre_dict_set(
                    pointer,
                    integer(key),
                    StrOwner::as_ptr(&replacement) as Word,
                );
            }
            drop((original, replacement, dictionary));
            assert!(dictionary_weak.upgrade().is_some());
            assert_eq!(imre_mapping_iter_next(iterator, &mut key, &mut value), 1);
            assert_eq!(Int(key).as_small(), Some(1));
            let second = StrOwner::from_raw(value as *const Str);
            imre_object_release(iterator);
            assert!(dictionary_weak.upgrade().is_none());
            assert_eq!(first.as_str(), "original");
            assert_eq!(second.as_str(), "replacement");
            drop((first, second));
        }
        assert!(original_weak.upgrade().is_none());
        assert!(replacement_weak.upgrade().is_none());
    }

    #[test]
    fn active_iterator_positions_survive_deletion_reinsertion_and_compaction() {
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: all keys/values are immediate Int words. Iterators and each
        // yielded key are consumed once; storage inspection returns copied lengths.
        unsafe {
            for key in 0..100 {
                imre_dict_set(dictionary, integer(key), integer(key));
            }
            let iterator = imre_dict_iter(dictionary, 0);
            let mut first = 0;
            assert_eq!(
                imre_mapping_iter_next(iterator, &mut first, std::ptr::null_mut()),
                1
            );
            assert_eq!(Int(first).as_small(), Some(0));
            for key in 1..80 {
                imre_dict_delete(dictionary, integer(key));
            }
            for key in 100..179 {
                imre_dict_set(dictionary, integer(key), integer(key));
            }
            assert_eq!(
                collect_keys(iterator),
                (80..100).chain(100..179).collect::<Vec<_>>()
            );
            assert!(
                object(dictionary)
                    .0
                    .with(|s| s.dictionary().tables.entry_count())
                    < 179
            );
            imre_object_release(iterator);
            imre_dict_delete(dictionary, integer(0));
            for key in 80..100 {
                imre_dict_delete(dictionary, integer(key));
            }
            assert!(object(dictionary).0.with(|s| {
                let table = &s.dictionary().tables;
                table.entry_count() <= 2 * table.len()
            }));
            imre_dict_set(dictionary, integer(120), integer(999));
            let iterator = imre_dict_iter(dictionary, 0);
            assert_eq!(collect_keys(iterator), (100..179).collect::<Vec<_>>());
            imre_object_release(iterator);
            imre_dict_delete(dictionary, integer(120));
            imre_dict_set(dictionary, integer(120), integer(1000));
            let iterator = imre_dict_iter(dictionary, 0);
            assert_eq!(
                collect_keys(iterator),
                (100..179)
                    .filter(|&key| key != 120)
                    .chain([120])
                    .collect::<Vec<_>>()
            );
            imre_object_release(iterator);
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn repeated_reinsertion_compacts_with_independent_live_cursors() {
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: the dictionary and both iterators stay rooted. Keys and values
        // are immediate integers and each output slot is initialized on success.
        unsafe {
            for key in 0..4 {
                imre_dict_set(dictionary, integer(key), integer(key));
            }
            let first = imre_dict_iter(dictionary, 0);
            let second = imre_dict_iter(dictionary, 0);
            let next = |iterator| {
                let mut key = 0;
                assert_eq!(
                    imre_mapping_iter_next(iterator, &mut key, std::ptr::null_mut()),
                    1
                );
                Int(key).as_small().unwrap()
            };
            assert_eq!(next(first), 0);
            assert_eq!(next(first), 1);
            assert_eq!(next(second), 0);
            for _ in 0..512 {
                imre_dict_delete(dictionary, integer(0));
                imre_dict_set(dictionary, integer(0), integer(0));
            }
            assert!(
                object(dictionary)
                    .0
                    .with(|s| s.dictionary().tables.entry_count())
                    <= 32
            );
            assert_eq!(next(first), 2);
            assert_eq!(next(second), 1);
            imre_object_release(first);
            imre_object_release(second);
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn iterator_mutation_errors_and_permanent_exhaustion_are_distinct() {
        let dictionary = imre_dict_new(2, 2);
        // SAFETY: every iterator remains rooted during inspection; step returns
        // owned values and exposes errors without invoking process-level fail.
        unsafe {
            let empty = imre_dict_iter(dictionary, 0);
            assert!(step(empty).unwrap().is_none());
            imre_dict_set(dictionary, integer(0), integer(0));
            assert!(step(empty).unwrap().is_none());
            imre_object_release(empty);

            let resized = imre_dict_iter(dictionary, 0);
            assert!(step(resized).unwrap().is_some());
            imre_dict_set(dictionary, integer(1), integer(1));
            assert!(matches!(step(resized), Err(IterationError::DictionarySize)));
            imre_object_release(resized);

            let changed = imre_dict_iter(dictionary, 0);
            assert_eq!(
                Int(step(changed).unwrap().unwrap().0.into_word()).as_small(),
                Some(0)
            );
            imre_dict_delete(dictionary, integer(0));
            imre_dict_set(dictionary, integer(2), integer(2));
            assert_eq!(
                Int(step(changed).unwrap().unwrap().0.into_word()).as_small(),
                Some(1)
            );
            assert!(matches!(step(changed), Err(IterationError::DictionaryKeys)));
            imre_object_release(changed);
            imre_object_release(dictionary);
        }
    }

    #[test]
    fn frozen_integer_tables_retain_the_first_wide_key_and_reject_writes() {
        let key = crate::wide_owner(BigInt::from(1_u128 << 120));
        let equal = crate::wide_owner(BigInt::from(1_u128 << 120));
        let first = Shared::downgrade(&key);
        let second = Shared::downgrade(&equal);
        // SAFETY: root each handle until its last access. The frozen
        // table acquires independent key ownership before list release.
        unsafe {
            let items = crate::imre_list_new();
            for number in [&key, &equal] {
                assert_eq!(
                    crate::imre_list_append(items, Shared::as_ptr(number) as usize),
                    1
                );
            }
            let set = imre_frozenset_ints(items);
            assert!(!set.is_null());
            crate::imre_list_release(items);
            drop(key);
            drop(equal);
            assert!(first.upgrade().is_some());
            assert!(second.upgrade().is_none());
            assert!(set_add(set, integer(11)).is_err());
            assert_eq!(imre_set_contains(set, integer(11)), 0);
            assert_eq!(Int(imre_set_len(set)).as_small(), Some(1));
            imre_object_release(set);
            assert!(first.upgrade().is_none());
        }
    }

    #[test]
    fn sets_deduplicate_integer_values_and_own_yielded_snapshots() {
        let original = crate::wide_owner(BigInt::from(1_u128 << 120));
        let equal = crate::wide_owner(BigInt::from(1_u128 << 120));
        let original_weak = Shared::downgrade(&original);
        let equal_weak = Shared::downgrade(&equal);
        let set = imre_set_new(2);
        // SAFETY: all keys are canonical rooted Int words. Every yielded owner
        // is transferred into Int before its independent output slot is reused.
        unsafe {
            imre_set_add(set, Shared::as_ptr(&original) as Word);
            imre_set_add(set, Shared::as_ptr(&equal) as Word);
            assert_eq!(Int(imre_set_len(set)).as_small(), Some(1));
            drop(equal);
            assert!(equal_weak.upgrade().is_none());
            drop(original);
            for key in [crate::MIN_SMALL, -1, 0, crate::MAX_SMALL] {
                imre_set_add(set, integer(key));
            }
            imre_set_discard(set, integer(7));
            assert_eq!(Int(imre_set_len(set)).as_small(), Some(5));
            let iterator = imre_set_iter(set);
            let mut snapshots = Vec::new();
            let mut word = 0;
            while imre_mapping_iter_next(iterator, &mut word, std::ptr::null_mut()) != 0 {
                snapshots.push(Int(word));
            }
            imre_object_release(iterator);
            let expected = Int::new(BigInt::from(1_u128 << 120));
            assert_eq!(imre_set_contains(set, expected.0), 1);
            imre_set_discard(set, expected.0);
            assert_eq!(imre_set_contains(set, expected.0), 0);
            imre_object_release(set);
            assert!(original_weak.upgrade().is_some());
            let mut actual: Vec<_> = snapshots
                .iter()
                .map(|value| value.big().as_ref().clone())
                .collect();
            actual.sort();
            assert_eq!(
                actual,
                [
                    BigInt::from(crate::MIN_SMALL),
                    BigInt::from(-1),
                    BigInt::from(0),
                    BigInt::from(crate::MAX_SMALL),
                    BigInt::from(1_u128 << 120),
                ]
            );
            drop(snapshots);
        }
        assert!(original_weak.upgrade().is_none());
    }

    #[test]
    fn nullable_keys_distinguish_missing_none_and_zero() {
        let set = imre_set_new(NULLABLE | 2);
        // SAFETY: zero denotes None in this family. Every other word
        // below is a small immediate. Both owners last until release.
        unsafe {
            assert_eq!(imre_set_contains(set, 0), 0);
            for word in [0, integer(0), integer(-1), 0] {
                imre_set_add(set, word);
            }
            assert_eq!(Int(imre_set_len(set)).as_small(), Some(3));
            let it = imre_set_iter(set);
            let mut words = Vec::new();
            let mut word = 0;
            while imre_mapping_iter_next(it, &mut word, std::ptr::null_mut()) != 0 {
                words.push(word);
            }
            imre_object_release(it);
            assert_eq!(words, [0, integer(0), integer(-1)]);
            imre_set_discard(set, 0);
            assert_eq!(imre_set_contains(set, 0), 0);
            assert_eq!(imre_set_contains(set, integer(0)), 1);
            imre_object_release(set);
        }
    }

    #[test]
    fn nullable_keys_retain_only_present_owners() {
        let set = imre_set_new(NULLABLE | 3);
        let text = StrOwner::new(Str::from("probe"));
        let weak = StrOwner::downgrade(&text);
        // SAFETY: text roots the borrowed word through insertion. The
        // successful insertion retains it until the entry is discarded.
        unsafe {
            imre_set_add(set, 0);
            imre_set_add(set, StrOwner::as_ptr(&text) as Word);
            drop(text);
            assert!(weak.upgrade().is_some());
            let equal = StrOwner::new(Str::from("probe"));
            imre_set_discard(set, StrOwner::as_ptr(&equal) as Word);
            assert!(weak.upgrade().is_none());
            assert_eq!(imre_set_contains(set, 0), 1);
            imre_object_release(set);
        }
    }

    #[test]
    fn sets_keep_exact_string_keys_and_reclaim_owner_after_iteration() {
        // SAFETY: the constructor's owned reference is transferred once to Rc.
        let set = unsafe { crate::ObjectOwner::from_raw(imre_set_new(3)) };
        let set_weak = crate::ObjectOwner::downgrade(&set);
        let pointer = crate::ObjectOwner::as_ptr(&set);
        let texts = ["é", "e\u{301}", "name\0suffix", "😺"];
        let mut keys_weak = Vec::new();
        // SAFETY: each string is rooted through insertion. The iterator roots the
        // set after its external owner is dropped, and outputs acquire their own Rc.
        unsafe {
            for text in texts {
                let key = StrOwner::new(Str::from(text));
                keys_weak.push(StrOwner::downgrade(&key));
                imre_set_add(pointer, StrOwner::as_ptr(&key) as Word);
                let duplicate = StrOwner::new(Str::from(text));
                imre_set_add(pointer, StrOwner::as_ptr(&duplicate) as Word);
            }
            assert_eq!(Int(imre_set_len(pointer)).as_small(), Some(4));
            let iterator = imre_set_iter(pointer);
            drop(set);
            assert!(set_weak.upgrade().is_some());
            let mut snapshots = Vec::new();
            let mut word = 0;
            while imre_mapping_iter_next(iterator, &mut word, std::ptr::null_mut()) != 0 {
                snapshots.push(StrOwner::from_raw(word as *const Str));
            }
            imre_object_release(iterator);
            assert!(set_weak.upgrade().is_none());
            let mut actual: Vec<_> = snapshots.iter().map(|key| key.as_str()).collect();
            let mut expected = texts.to_vec();
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected);
            assert!(keys_weak.iter().all(|key| key.upgrade().is_some()));
            drop(snapshots);
        }
        assert!(keys_weak.iter().all(|key| key.upgrade().is_none()));
    }

    #[test]
    fn sorted_snapshots_do_not_borrow_the_source() {
        let set = imre_set_new(2);
        let mut pair = [0; 2];
        let mut len = 0;
        let mut owner = std::ptr::null();
        // SAFETY: pair and owner are kept until their respective last reads.
        unsafe {
            imre_set_add(set, integer(4));
            imre_set_add(set, integer(-2));
            let data = imre_set_sorted_snapshot(set, &mut pair, &mut len, &mut owner);
            imre_set_add(set, integer(1));
            assert!(owner.is_null());
            assert_eq!(data, pair.as_ptr());
            assert_eq!(len, 2);
            assert_eq!(pair, [integer(-2), integer(4)]);
            let data = imre_set_sorted_snapshot(set, &mut pair, &mut len, &mut owner);
            imre_object_release(set);
            assert!(!owner.is_null());
            assert_eq!(
                std::slice::from_raw_parts(data, len),
                [integer(-2), integer(1), integer(4)]
            );
            crate::imre_list_release(owner);
        }
    }

    #[test]
    fn two_immediate_keys_stay_inline_until_a_cursor_registers() {
        let set = imre_set_new(2);
        // SAFETY: both owners stay live through their last use.
        unsafe {
            for n in [1, -1, -1] {
                imre_set_add(set, integer(n));
            }
            imre_set_discard(set, integer(1));
            imre_set_discard(set, integer(2));
            assert_eq!(imre_set_contains(set, integer(-1)), 1);
            imre_set_add(set, integer(1));
            assert_eq!(imre_set_len(set), integer(2));
            assert!(object(set).0.with(|s| s.set().table.get().is_none()));
            let cursor = imre_set_iter(set);
            assert!(object(set).0.with(|s| s.set().table.get().is_some()));
            assert!(step(cursor).unwrap().is_some());
            imre_set_add(set, integer(3));
            assert!(matches!(step(cursor), Err(IterationError::SetSize)));
            imre_object_release(cursor);
            imre_object_release(set);
        }
    }

    #[test]
    fn set_iteration_checks_size_but_ignores_duplicate_adds_and_missing_discards() {
        let set = imre_set_new(2);
        // SAFETY: the set and iterators remain rooted; all values are immediate
        // integers and step returns only independent owners or an error.
        unsafe {
            let empty = imre_set_iter(set);
            assert!(step(empty).unwrap().is_none());
            imre_set_add(set, integer(0));
            assert!(step(empty).unwrap().is_none());
            imre_object_release(empty);

            let resized = imre_set_iter(set);
            imre_set_add(set, integer(0));
            imre_set_discard(set, integer(1));
            assert!(step(resized).unwrap().is_some());
            imre_set_add(set, integer(1));
            assert!(matches!(step(resized), Err(IterationError::SetSize)));
            imre_object_release(resized);

            let same_size = imre_set_iter(set);
            let yielded = step(same_size).unwrap().unwrap().0;
            imre_set_discard(set, yielded.into_word());
            imre_set_add(set, integer(2));
            // Sets have no dictionary-style remaining-key check or ordering
            // guarantee when deletion/insertion restores the original size.
            while step(same_size).unwrap().is_some() {}
            imre_object_release(same_size);
            imre_object_release(set);
        }
    }

    thread_local! {
        pub(super) static HASHED_BYTES: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn repeated_probes_hash_each_long_owner_once() {
        for size in [64, 512, 4096] {
            let key = StrOwner::new(Str::from("x".repeat(size)));
            let absent = StrOwner::new(Str::from("é".repeat(size)));
            HASHED_BYTES.set(0);
            // SAFETY: both owners root exact string keys. Values are tagged
            // immediate integers, and the dictionary stays live for all probes.
            unsafe {
                let owner = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
                let dict = crate::ObjectOwner::as_ptr(&owner);
                for _ in 0..size {
                    imre_dict_set(dict, key.word(), integer(7));
                    assert_eq!(imre_dict_contains(dict, absent.word()), 0);
                    assert_eq!(imre_dict_get(dict, key.word()), integer(7));
                }
            }
            assert_eq!(HASHED_BYTES.get(), key.len() + absent.len());
        }
    }

    #[test]
    fn default_updates_hash_once_on_miss_and_hit() {
        let key = StrOwner::new(Str::new("one"));
        HASHED_BYTES.set(0);
        // SAFETY: the dictionary and key are rooted, and both integers are immediate.
        unsafe {
            let owner = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let dict = crate::ObjectOwner::as_ptr(&owner);
            for n in 1..=2 {
                accumulate::imre_dict_accumulate_default(
                    dict,
                    key.word(),
                    integer(5),
                    integer(1),
                    0,
                );
                assert_eq!(HASHED_BYTES.get(), n * key.len());
            }
            assert_eq!(imre_dict_get(dict, key.word()), integer(7));
        }
    }

    #[test]
    fn churn_after_large_deletions_compacts_a_small_index() {
        for peak in [1024, 16_384] {
            let mut table = Table::<usize, usize>::new();
            assert!(table.reserve(peak).is_ok());
            let reserved = table.index.num_buckets();
            for key in 0..peak {
                assert!(matches!(table.insert(key, key), Ok(None)));
            }
            assert_eq!(table.index.num_buckets(), reserved);
            let cursor = table.iterator_position();
            cursor.set(peak - 2);
            for key in 0..peak - 4 {
                assert!(matches!(table.remove(&key), Ok(Some(_))));
            }
            // Keep the first three entries and repeatedly replace the last.
            for key in peak..peak + 128 {
                assert!(matches!(table.remove(&(key - 1)), Ok(Some(_))));
                assert!(matches!(table.insert(key, key), Ok(None)));
                if key >= peak + 32 {
                    assert!(table.index.num_buckets() <= 64);
                }
            }
            let expected = [peak - 4, peak - 3, peak - 2, peak + 127];
            assert!(table.entries.iter().flatten().map(|e| e.key).eq(expected));
            assert_eq!(cursor.get(), 2);
            for key in expected {
                let position = table.position(HASHER.hash_one(key), &key).unwrap();
                assert_eq!(table.entries[position].as_ref().unwrap().value, key);
            }
        }
    }
}
