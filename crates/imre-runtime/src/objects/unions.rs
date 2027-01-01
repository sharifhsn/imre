//! Closed unions use three alignment bits of their exact heap payload.
//! Zero is reserved for absent optionals and partially initialized storage.
//! Words one and two represent the bool singletons; other nonzero words carry a member tag.
use crate::Word;

use super::words::WordKind;
use super::{Bytes, Int, Object, Str, object};
use crate::shared::Shared;
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};

// Every member address is a shared allocation, whose alignment is `ALIGN`, not
// the narrower alignment of the value type on 32-bit targets.
const _: () = assert!(crate::shared::ALIGN >= 8 && align_of::<Word>() >= 8);

/// Transfer a nullable text or bytes owner into the corresponding union.
/// The null word is None in both layouts and must remain untagged.
pub(super) fn text_or_bytes(word: Word, kind: u32) -> Word {
    debug_assert!(matches!(kind, 3 | 8));
    debug_assert_eq!(word & 7, 0);
    if word != 0 && kind == 8 {
        word | 1
    } else {
        word
    }
}

/// Recovers the original address and the runtime descriptor for its owner.
pub(super) fn member(value: Word) -> (Word, WordKind) {
    // No live allocation has a null address. These otherwise unused tagged
    // words encode Python's two bool singletons, just like nullable bool.
    if matches!(value, 1 | 2) {
        return (value - 1, WordKind::new(1));
    }
    let kind = match value & 7 {
        0 => 3,                                      // str
        1 => 8,                                      // bytes
        2 => 5, // Object with a truth protocol, including bytearray
        3 => 5, // always-true Object, including a text stream
        4 => 6, // fixed record
        6 => 5, // pathlib.Path or a binary stream
        5 => return (value >> 3, WordKind::new(10)), // ordinary Enum tag
        7 => return (integer_member(value), WordKind::new(2)),
        _ => unreachable!(),
    };
    (value & !7, WordKind::new(kind))
}

/// Collapse a boxed None into the unique absent optional word. A live
/// Object owner carries tag 2 and a function record carries tag 4.
///
/// # Safety
/// The caller transfers one owning object view or a nullable zero.
/// If a certified provider can enter this view, the compiler checks
/// the destination callable signature against that provider ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_from_object(word: usize) -> usize {
    if word == 0 {
        return 0;
    }
    let ptr = word as *const Object;
    // SAFETY: this view roots its concrete member until we release or transfer it.
    if unsafe { super::exceptions::imre_system_exit_code_kind(ptr) } == 0 {
        // SAFETY: the caller transferred this owner for the None arm.
        drop(unsafe { crate::ObjectOwner::from_raw(ptr) });
        return 0;
    }
    // An erased callback may have travelled through a mutable mapping.
    // Transfer its original singleton to the callable arm, so the data
    // arm remains disjoint from callable() even after widening.
    // SAFETY: the incoming owner roots the record until retained.
    unsafe {
        let function = super::typing::provider_payload(ptr);
        if !function.is_null() {
            super::records::imre_record_retain(function);
            drop(crate::ObjectOwner::from_raw(ptr));
            return function as usize | 4;
        }
    }
    word | 2
}

/// # Safety
/// The caller transfers raw f64 bits or a nullable float owner, as indicated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_from_float(word: Word, optional: bool) -> Word {
    let bits = if optional {
        if word == 0 {
            return 0;
        }
        // SAFETY: the optional owned its boxed float until this read and release.
        unsafe {
            let value = crate::floats::imre_float_unbox(word);
            crate::floats::imre_float_box_release(word);
            value.to_bits() as Word
        }
    } else {
        word
    };
    // SAFETY: kind 7 takes the unboxed float bits; the result owns the box.
    unsafe { (super::boxed_values::imre_box_value(7, bits) as Word) | 2 }
}

/// # Safety
/// The caller transfers a narrowed float member, or zero for an optional result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_into_float(word: Word, optional: bool) -> Word {
    if word == 0 {
        return 0;
    }
    // SAFETY: this tag denotes a boxed float in every admitted timestamp union.
    let owner = unsafe { crate::ObjectOwner::from_raw((word & !7) as *const Object) };
    // SAFETY: the acquired owner roots this immutable scalar through the read.
    let bits = unsafe {
        owner.0.with(|storage| match storage {
            super::Storage::ObjectValue(value) => value.word,
            _ => unreachable!(),
        })
    };
    if optional {
        crate::floats::imre_float_box(f64::from_bits(bits as u64))
    } else {
        bits
    }
}

/// A standalone HeapInt has four guaranteed alignment bits. The fourth
/// bit discriminates a signed 60-bit immediate without changing the low
/// three bits used by union dispatch. Prefix slots use that bit internally,
/// so convert them to standalone digits only when they enter a union.
const _: () = assert!(align_of::<crate::HeapInt>() >= 16 && size_of::<Word>() == 8);
const IMMEDIATE: Word = 15;
const INLINE_MIN: i64 = -(1_i64 << 59);
const INLINE_MAX: i64 = (1_i64 << 59) - 1;

#[inline]
fn integer_member(word: Word) -> Word {
    if word & 15 == IMMEDIATE {
        // Arithmetic shift sign-extends and restores the native low tag.
        ((word as i64) >> 3) as Word
    } else {
        word & !7
    }
}

#[inline]
pub(super) fn integer(value: Int) -> Word {
    if let Some(n) = value.as_inline() {
        if (INLINE_MIN..=INLINE_MAX).contains(&n) {
            return ((n as Word) << 4) | IMMEDIATE;
        }
        return (Shared::into_raw(crate::wide_owner(BigInt::from(n))) as Word) | 7;
    }
    if value.is_prefix() {
        return (Shared::into_raw(crate::wide_owner(value.big().into_owned())) as Word) | 7;
    }
    value.into_raw() | 7
}

/// # Safety
/// Takes ownership of an exact integer word, or zero for an absent optional.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_from_int(word: Word) -> Word {
    if word == 0 { 0 } else { integer(Int(word)) }
}

/// # Safety
/// Takes ownership of a present bool or integer member; restores the canonical
/// immediate representation before it is used as an integer or dictionary key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_into_int(word: Word) -> Word {
    if matches!(word, 1 | 2) {
        return Int::small(i64::from(word == 2)).unwrap().into_raw();
    }
    if word & 15 == IMMEDIATE {
        return integer_member(word);
    }
    let value = Int(integer_member(word));
    value
        .big()
        .to_i64()
        .and_then(Int::small)
        .unwrap_or(value)
        .into_raw()
}

/// Keep class handles distinct from their string names in containers
/// and repr. Tag 3 denotes an always-true Object owner.
///
/// # Safety
/// The caller transfers an owned class handle or an absent optional.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_from_class(word: usize) -> usize {
    if word == 0 {
        return 0;
    }
    // SAFETY: class handles own an interned name with representation 11.
    let held = unsafe { super::words::OwnedWord::from_owned(word, WordKind::new(11)) };
    let view = Object(super::StorageCell::new(super::Storage::ObjectValue(held)));
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(view)) as usize | 3
}

/// # Safety
/// The caller transfers a narrowed class view, or zero for an optional result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_into_class(value: usize) -> usize {
    if value == 0 {
        return 0;
    }
    debug_assert_eq!(value & 7, 3);
    // SAFETY: the view holds the original class object until acquisition.
    unsafe { unbox_owner(value, 11) }
}

/// Transfer a narrowed list[int] out of its owning union view.
///
/// # Safety
/// The caller transfers an owning int-list view with union tag 2.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_into_int_list(value: Word) -> Word {
    debug_assert_eq!(value & 7, 2);
    // SAFETY: the view holds an int list until acquisition.
    unsafe { unbox_owner(value, 4) }
}

/// # Safety
/// The tagged word owns a boxed view holding the indicated representation.
unsafe fn unbox_owner(value: usize, expected: u32) -> usize {
    // SAFETY: the union owns this view, which roots the member until acquisition.
    unsafe {
        let view = crate::ObjectOwner::from_raw((value & !7) as *const Object);
        let (kind, word) = super::exceptions::exit_word(crate::ObjectOwner::as_ptr(&view));
        debug_assert_eq!(kind.raw(), expected);
        kind.acquire(word).into_word()
    }
}

/// # Safety
/// `value` is zero or a rooted, correctly tagged text union member.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_retain(value: Word) {
    let (word, kind) = member(value);
    // SAFETY: removing the tag restores the exact rooted allocation's address.
    unsafe { kind.retain(word) }
}

/// # Safety
/// Transfers one owner with the same encoding as `imre_union_retain`, or zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_release(value: Word) {
    let (word, kind) = member(value);
    // SAFETY: the caller transfers the owner selected by the immutable tag.
    unsafe { kind.release(word) }
}

/// # Safety
/// Borrows the exact rooted union member. Zero is false.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_union_truthy(value: Word) -> u32 {
    if value <= 2 {
        return u32::from(value == 2);
    }
    if value & 15 == IMMEDIATE {
        return u32::from(value != IMMEDIATE);
    }
    let (word, _) = member(value);
    // SAFETY: the caller roots the selected member and no user code runs here.
    unsafe {
        u32::from(match value & 7 {
            0 => !(*(word as *const Str)).is_empty(),
            1 => !(&*(word as *const Bytes)).is_empty(),
            2 => {
                let ptr = word as *const Object;
                match object(ptr).0.with(|s| match s {
                    super::Storage::Set(set) => Some(!set.is_empty()),
                    super::Storage::ByteArray(bytes) => Some(!bytes.is_empty()),
                    super::Storage::ObjectValue(_) | super::Storage::ModuleMember(_) => None,
                    _ => Some(crate::finish(
                        s.sequence().map(|words| !words.values.is_empty()),
                        false,
                    )),
                }) {
                    Some(result) => result,
                    None => super::exceptions::imre_system_exit_code_truth(ptr) != 0,
                }
            }
            4 => {
                // Empty tuples are false. Class and function records can
                // also have no fields, but still denote live objects.
                let record = word as *const usize;
                !super::records::imre_record_is_exact_tuple(record)
                    || super::records::descriptor(record).length != 0
            }
            7 => !Int::borrow(word).big().is_zero(),
            _ => true,
        })
    }
}

/// Reads the list or tuple length without copying its elements.
///
/// # Safety
/// The caller roots a tagged str list (2) or a tuple of strs (4).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_string_iterable_len(value: Word) -> Word {
    let (word, _) = member(value);
    if value & 7 == 2 {
        // SAFETY: the original list is rooted throughout this length read.
        return unsafe { super::imre_seq_len(word as *const Object) };
    }
    debug_assert_eq!(value & 7, 4);
    // SAFETY: the tuple owns a live descriptor with its fixed, bounded arity.
    (unsafe { super::records::descriptor(word as *const Word).length } << 1) | 1
}

/// Returns the original list for live iteration, or copies immutable tuple field references.
/// The tuple itself remains available wherever the Iterable is stored or formatted.
///
/// # Safety
/// The caller roots an exact list of strings (tag 2) or a tuple containing only strings (tag 4).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_string_iterable_list(value: Word) -> *const Object {
    let (word, _) = member(value);
    if value & 7 == 2 {
        // SAFETY: the tagged value roots this live sequence handle.
        return crate::ObjectOwner::into_raw(unsafe { crate::ObjectOwner::acquire_word(word) });
    }
    debug_assert_eq!(value & 7, 4);
    let fields = word as *const Word;
    // SAFETY: the descriptor describes the rooted tuple payload and all its initialized str fields.
    let entries =
        unsafe { std::slice::from_raw_parts(fields, super::records::descriptor(fields).len()) };
    let mut words = super::Words::new(3);
    if words.values.try_reserve_exact(entries.len()).is_err() {
        return super::finish(Err(super::Error::allocation()), std::ptr::null());
    }
    words.values.extend(entries.iter().map(|&entry| {
        // SAFETY: the immutable tuple keeps this str alive while taking the list's own reference.
        unsafe { WordKind::new(3).acquire(entry) }.into_word()
    }));
    crate::ObjectOwner::into_raw(words.into_object())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StrOwner;

    #[test]
    fn tagged_members_keep_exact_owners_and_truth_values() {
        let text = StrOwner::new(Str::from("text"));
        let bytes = crate::BytesOwner::default();
        let text_word = StrOwner::as_ptr(&text) as Word;
        let bytes_word = crate::BytesOwner::as_ptr(&bytes) as Word | 1;
        // SAFETY: both locals root their exact tagged payloads throughout.
        unsafe {
            assert_eq!(imre_union_truthy(text_word), 1);
            assert_eq!(imre_union_truthy(bytes_word), 0);
            let text_owner = WordKind::new(9).acquire(text_word);
            let bytes_owner = WordKind::new(9).acquire(bytes_word);
            assert_eq!(StrOwner::strong_count(&text), 2);
            assert_eq!(crate::BytesOwner::strong_count(&bytes), 2);
            drop(text_owner);
            drop(bytes_owner);
            assert_eq!(StrOwner::strong_count(&text), 1);
            assert_eq!(crate::BytesOwner::strong_count(&bytes), 1);
            drop(WordKind::new(256 | 9).acquire(0));
        }
    }
}

#[cfg(test)]
mod packed_integer_tests {
    use super::*;

    #[test]
    fn integer_tag_boundaries_and_original_word_ownership() {
        for n in [
            i64::MIN,
            crate::MIN_SMALL,
            INLINE_MIN - 1,
            INLINE_MIN,
            -123,
            -1,
            0,
            1,
            2,
            123,
            INLINE_MAX,
            INLINE_MAX + 1,
            crate::MAX_SMALL,
            i64::MAX,
        ] {
            let word = integer(Int::from(n));
            assert_eq!(word & 7, 7);
            assert_eq!(
                word & 15 == IMMEDIATE,
                (INLINE_MIN..=INLINE_MAX).contains(&n)
            );
            let (raw, kind) = member(word);
            assert_eq!(kind.raw(), 2);
            // SAFETY: word remains live until the final conversion to Int.
            unsafe {
                assert_eq!(Int::borrow(raw).as_i128(), Some(i128::from(n)));
                let copy = WordKind::new(9).acquire(word);
                assert_eq!(imre_union_truthy(word), u32::from(n != 0));
                let restored = Int(imre_union_into_int(word));
                assert_eq!(restored.as_i128(), Some(i128::from(n)));
                assert_eq!(
                    restored.as_small(),
                    Int::small(n).map(|v| v.as_small().unwrap())
                );
                drop(copy);
            }
        }
    }

    #[test]
    fn extended_scalars_do_not_collide_with_other_union_tags() {
        for n in [1_i64 << 62, (1_i64 << 62) + 2, i64::MAX] {
            let word = integer(crate::prefix_words::scalar(n));
            assert_eq!(word & 15, 7);
            // SAFETY: integer transferred one owner of this positive value.
            let value = Int(unsafe { imre_union_into_int(word) });
            assert_eq!(value.to_i64(), Some(n));
        }
    }

    #[test]
    fn scalar_prefixes_do_not_alias_inline_integer_tags() {
        for n in [i128::from(i64::MIN), 1_i128 << 63, -1_i128 << 64] {
            let value = crate::prefix_words::scalar(n);
            assert!(value.is_prefix());
            let word = integer(value);
            assert_eq!(word & 15, 7);
            // SAFETY: consumes this test's only union owner.
            let restored = Int(unsafe { imre_union_into_int(word) });
            assert_eq!(restored.as_i128(), Some(n));
        }
    }

    #[test]
    fn union_owns_a_packed_prefix_after_the_list_drops() {
        let seed = Int::new(BigInt::from(1_u128 << 100));
        let prefixes = crate::integer_prefixes(&vec![Int::from(1); 40], Some(&seed))
            .ok()
            .unwrap();
        let word = integer(prefixes[3].clone());
        drop(prefixes);
        // SAFETY: the tagged word carries a live integer owner, including after cloning.
        unsafe {
            imre_union_retain(word);
            imre_union_release(word);
            assert_eq!(imre_union_truthy(word), 1);
            assert_eq!(
                Int(imre_union_into_int(word)).big().as_ref(),
                &(seed.big().as_ref() + 3)
            );
        }
    }
}
