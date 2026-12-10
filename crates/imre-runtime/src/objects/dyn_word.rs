//! The universal value word: one tagged machine word that can hold any Python value.
//!
//! This is the runtime half of the admitted dynamic fallback. It is not the general
//! object runtime in `crate::dynamic`: a universal word is a view over the existing
//! native shapes, chosen so the two commonest dynamic values convert for free.
//!
//! | low bits | value | payload |
//! |---|---|---|
//! | `xx1` | small `int` | the `int` word itself |
//! | `000` | record: class instance, tuple, callable | the record word itself |
//! | `010` | exact `str` | `Shared<Str>` pointer |
//! | `100` | runtime object | `Shared<Object>`: a container, an exception, ..., or a box |
//! | `110` | immediate | `None`, `False`, `True`, `NotImplemented`, `Ellipsis` |
//!
//! Word 0 is "no value" (an error return or an unbound slot) and is never a value.
//!
//! Kinds with no tag of their own (float, bytes, a heap int, an int list, an enum
//! member, a builtin class, a function) ride in a `Storage::ObjectValue` box under tag
//! `100`. Canonical form: a box never holds a value that has an inline form, so one
//! Python value has one word and identity agrees with the class test.

use crate::Word;
use std::borrow::Cow;

use num_traits::ToPrimitive;

use super::exceptions::{Error, Kind};
use super::words::{NULLABLE, OwnedWord, WordKind};
use super::{Bytes, Object, Storage, StorageCell, Str, boxed_values, object, records};
use crate::{Int, StrOwner};

/// Class ids and tags shared with the compiler, which includes the same file.
#[allow(dead_code)]
mod layout {
    /// A universal word is a runtime `Word` (64 bits on every target).
    type DynWord = crate::Word;
    include!("dyn_classes.rs");
}
use layout::*;

mod members {
    include!("dyn_builtin_members.rs");
}

// Str and Object values live in shared allocations, which are 8-aligned on every
// target (crate::shared), so their addresses leave the three tag bits free.
const _: () = assert!(crate::shared::ALIGN >= 8 && size_of::<Word>() >= 8);

fn kind(raw: u32) -> WordKind {
    WordKind::new(raw)
}

fn is_singleton(word: Word) -> bool {
    matches!(word, DYN_NOT_IMPLEMENTED | DYN_ELLIPSIS)
}

/// The display text of a word that has no concrete native value behind it.
pub(super) fn constant_name(word: Word) -> Option<&'static str> {
    match word {
        0 => Some("<unbound>"),
        DYN_NOT_IMPLEMENTED => Some("NotImplemented"),
        DYN_ELLIPSIS => Some("Ellipsis"),
        _ => None,
    }
}

/// Borrows the concrete value a universal word denotes.
///
/// # Safety
/// `word` is a rooted universal word. It is not `NotImplemented` or `Ellipsis`,
/// which have no concrete native representation; callers test for them first.
pub(super) unsafe fn decode(word: Word) -> (WordKind, Word) {
    if word & 1 != 0 {
        return (kind(2), word);
    }
    match word & DYN_TAG_MASK {
        DYN_TAG_RECORD => {
            if word == 0 {
                super::fail("SystemError", "a dynamic value is missing");
            }
            (kind(6), word)
        }
        DYN_TAG_STR => (WordKind::STR, word & !DYN_TAG_MASK),
        DYN_TAG_OBJECT => {
            let pointer = word & !DYN_TAG_MASK;
            // SAFETY: the tag denotes a rooted runtime object; the read does not reenter.
            unsafe {
                object(pointer as *const Object)
                    .0
                    .with(super::exceptions::projected_word)
            }
            .unwrap_or((WordKind::OBJECT, pointer))
        }
        _ => match word {
            DYN_NONE => (kind(0), 0),
            DYN_FALSE => (kind(1), 0),
            DYN_TRUE => (kind(1), 1),
            _ => super::fail(
                "SystemError",
                "a dynamic singleton has no native representation",
            ),
        },
    }
}

fn boxed(value: OwnedWord) -> Word {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ObjectValue(value),
    )))) as Word
        | DYN_TAG_OBJECT
}

/// Moves an owned concrete word into its canonical universal form.
///
/// # Safety
/// `value` owns a word of its stated kind (including nullable, union and universal
/// kinds).
pub(super) unsafe fn encode(value: OwnedWord) -> Word {
    if value.kind.raw() == DYN_WORD_KIND {
        return value.into_word();
    }
    // SAFETY: the owner roots its word for the borrow.
    let (concrete, word) = unsafe { boxed_values::concrete(value.kind, value.word) };
    let inline =
        matches!(concrete.raw(), 0 | 1 | 3 | 5 | 6) || (concrete.raw() == 2 && word & 1 != 0);
    if !inline && value.kind.raw() == 5 {
        // Already a box (or a module member) around a value with no inline form.
        return value.into_word() | DYN_TAG_OBJECT;
    }
    let value = if concrete == value.kind && word == value.word {
        value
    } else {
        // The payload sat inside an optional, a union or a box. Take a reference to
        // it before the outer owner goes away.
        // SAFETY: the outer owner keeps the projected payload alive until acquired.
        let inner = unsafe { concrete.acquire(word) };
        drop(value);
        inner
    };
    match value.kind.raw() {
        0 => DYN_NONE,
        1 => {
            if value.word == 0 {
                DYN_FALSE
            } else {
                DYN_TRUE
            }
        }
        2 if value.word & 1 != 0 => value.into_word(),
        3 => value.into_word() | DYN_TAG_STR,
        5 => value.into_word() | DYN_TAG_OBJECT,
        6 => value.into_word(),
        _ => boxed(value),
    }
}

/// Takes one reference to the concrete value of a universal word and drops the word.
///
/// # Safety
/// `word` is an owned universal word that decodes to `(concrete, value)`.
unsafe fn extract(word: Word, concrete: WordKind, value: Word) -> Word {
    let direct = match word & DYN_TAG_MASK {
        DYN_TAG_RECORD | DYN_TAG_STR => true,
        DYN_TAG_OBJECT => concrete.raw() == 5 && value == word & !DYN_TAG_MASK,
        _ => true,
    };
    if direct || word & 1 != 0 {
        // The word itself is the owner of the payload: the reference moves.
        return value;
    }
    // SAFETY: the box roots its payload until this acquisition; then the box goes.
    unsafe {
        let payload = concrete.acquire(value).into_word();
        imre_dyn_release(word);
        payload
    }
}

/// The Python type name of a rooted universal word, for diagnostics.
///
/// # Safety
/// `word` is a rooted universal word.
pub(super) unsafe fn type_name(word: Word) -> Cow<'static, str> {
    match word {
        DYN_NOT_IMPLEMENTED => return "NotImplementedType".into(),
        DYN_ELLIPSIS => return "ellipsis".into(),
        _ => {}
    }
    // SAFETY: the caller roots the word.
    let (concrete, value) = unsafe { decode(word) };
    match concrete.raw() {
        6 => {
            // SAFETY: a rooted record owns its immutable descriptor and names.
            unsafe {
                match records::descriptor(value as *const Word)
                    .semantics
                    .as_ref()
                {
                    Some(semantics) if !semantics.name.is_null() => {
                        let bytes = std::slice::from_raw_parts(semantics.name, crate::usize_of(semantics.name_len));
                        std::str::from_utf8_unchecked(bytes).to_owned().into()
                    }
                    Some(semantics) if semantics.kind == 1 => "tuple".into(),
                    Some(_) => "object".into(),
                    None => "function".into(),
                }
            }
        }
        // SAFETY: the word is rooted with this concrete kind.
        0..=5 | 7 | 8 | 10 => unsafe { super::exceptions::word_type_name(concrete, value) },
        11 => "type".into(),
        14 => "function".into(),
        _ => "object".into(),
    }
}

fn type_error(expected: &str, actual: &str) -> Error {
    Error::new(
        Kind::TypeError,
        format!("expected {expected}, got {actual}"),
    )
}

fn kind_name(raw: u32) -> &'static str {
    match raw & !NULLABLE {
        0 => "None",
        1 => "bool",
        2 => "int",
        3 => "str",
        4 | 5 => "a native container or object",
        6 => "a class instance or tuple",
        7 => "float",
        8 => "bytes",
        10 => "an enum member",
        11 => "a class",
        14 => "a function",
        _ => "another value",
    }
}

/// # Safety
/// `word` is zero or a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_retain(word: Word) {
    if word & 1 != 0 {
        return;
    }
    // SAFETY: the tag selects the exact allocation family of a rooted value.
    unsafe {
        match word & DYN_TAG_MASK {
            DYN_TAG_RECORD => records::imre_record_retain(word as *const Word),
            DYN_TAG_STR => StrOwner::increment_strong_count((word & !DYN_TAG_MASK) as *const Str),
            DYN_TAG_OBJECT => {
                crate::ObjectOwner::increment_strong_count((word & !DYN_TAG_MASK) as *const Object)
            }
            _ => {}
        }
    }
}

/// # Safety
/// Consumes one reference to a universal word; zero is accepted and ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_release(word: Word) {
    if word & 1 != 0 {
        return;
    }
    // SAFETY: the caller transfers the reference selected by the tag.
    unsafe {
        match word & DYN_TAG_MASK {
            DYN_TAG_RECORD => records::imre_record_release(word as *const Word),
            DYN_TAG_STR => StrOwner::decrement_strong_count((word & !DYN_TAG_MASK) as *const Str),
            DYN_TAG_OBJECT => records::release_object_word(crate::ObjectOwner::from_raw(
                (word & !DYN_TAG_MASK) as *const Object,
            )),
            _ => {}
        }
    }
}

/// Converts an owned word of any concrete kind to a universal word. Boxes only a
/// kind that has no inline form.
///
/// # Safety
/// `word` is an owned value of `kind`, as the compiler's static type describes it.
/// A bare float passes its bits; a nullable kind passes zero for `None`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_from_word(kind: u32, word: Word) -> Word {
    // SAFETY: the caller transfers one correctly typed owner.
    unsafe { encode(OwnedWord::from_owned(word, WordKind::new(kind))) }
}

/// Converts an owned universal word to a concrete kind, checking its class.
/// Returns 1 and writes the owned word; on a mismatch returns 0 with `TypeError`
/// pending. The universal word is consumed either way.
///
/// # Safety
/// `word` is an owned universal word and `out` is writable. A record target is only
/// tag-checked here; the caller has already tested the class id.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_into_word(word: Word, target: u32, out: *mut Word) -> u32 {
    let nullable = target & NULLABLE != 0;
    let base = target & !NULLABLE;
    if base == DYN_WORD_KIND {
        // SAFETY: the caller supplies a writable result slot.
        unsafe { out.write(word) };
        return 1;
    }
    if is_singleton(word) {
        // SAFETY: the singleton is rooted by being an immediate.
        let actual = unsafe { type_name(word) };
        return type_error(kind_name(target), &actual).returning(0);
    }
    // SAFETY: the caller owns the word for this call.
    let (concrete, value) = unsafe { decode(word) };
    if concrete.raw() == 0 && (nullable || base == 0) {
        // SAFETY: the caller supplies a writable result slot.
        unsafe { out.write(0) };
        return 1;
    }
    let matches = match base {
        // bool is an int in Python; an int target accepts it as 0 or 1.
        2 => matches!(concrete.raw(), 1 | 2),
        // A float target accepts an int, as a float annotation does.
        7 => matches!(concrete.raw(), 1 | 2 | 7),
        other => concrete.raw() == other,
    };
    if !matches {
        // SAFETY: the word is still owned here and is released after the message.
        unsafe {
            let actual = type_name(word);
            imre_dyn_release(word);
            return type_error(kind_name(target), &actual).returning(0);
        }
    }
    // SAFETY: the decoded payload stays rooted by the word until extracted.
    let result = unsafe {
        match (base, concrete.raw()) {
            (1, _) => value + Word::from(nullable),
            (2, 1) => Int::small(value as i64).unwrap().into_raw(),
            (7, 7) => {
                imre_dyn_release(word);
                if nullable {
                    crate::floats::imre_float_box(f64::from_bits(value as u64))
                } else {
                    value
                }
            }
            (7, _) => {
                let number = if concrete.raw() == 1 {
                    value as f64
                } else {
                    Int::borrow(value).big().to_f64().unwrap_or(f64::INFINITY)
                };
                imre_dyn_release(word);
                if nullable {
                    crate::floats::imre_float_box(number)
                } else {
                    number.to_bits() as Word
                }
            }
            _ => extract(word, concrete, value),
        }
    };
    // SAFETY: the caller supplies a writable result slot.
    unsafe { out.write(result) };
    1
}

/// A float always travels boxed.
#[unsafe(no_mangle)]
pub extern "C" fn imre_dyn_from_float(value: f64) -> Word {
    // SAFETY: kind 7 carries the raw bits and owns nothing.
    boxed(unsafe { OwnedWord::from_owned(value.to_bits() as Word, WordKind::new(7)) })
}

/// Returns 1 and writes the float; 0 with `TypeError` pending. Accepts an int.
///
/// # Safety
/// `word` is an owned universal word and `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_into_float(word: Word, out: *mut f64) -> u32 {
    let mut bits = 0 as Word;
    // SAFETY: forwarded contract; the local receives the raw float bits.
    let ok = unsafe { imre_dyn_into_word(word, 7, &mut bits) };
    if ok != 0 {
        // SAFETY: the caller supplies a writable result slot.
        unsafe { out.write(f64::from_bits(bits as u64)) };
    }
    ok
}

/// Unwraps an owned boxed view (`ObjectValue`) or native object to canonical form.
///
/// # Safety
/// `value` is an owned native object pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_from_object(value: *const Object) -> Word {
    // SAFETY: the caller transfers one object reference.
    unsafe { imre_dyn_from_word(5, value as Word) }
}

/// Boxes an owned universal word for the interfaces that take an `ObjectValue`.
///
/// # Safety
/// `word` is an owned universal word other than `NotImplemented` or `Ellipsis`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_into_object(word: Word) -> *const Object {
    // SAFETY: the caller owns the word; a box or module member is already a view.
    unsafe {
        if word & 1 == 0 && word & DYN_TAG_MASK == DYN_TAG_OBJECT {
            let pointer = (word & !DYN_TAG_MASK) as *const Object;
            // A metadata member has no scalar projection but keeps its own identity.
            if object(pointer).0.with(|storage| {
                matches!(storage, Storage::ObjectValue(_) | Storage::ModuleMember(_))
            }) {
                return pointer;
            }
        }
        let (concrete, value) = decode(word);
        let view = boxed_values::imre_box_value(concrete.raw(), value);
        imre_dyn_release(word);
        view
    }
}

/// # Safety
/// `word` is an owned closed-union word (kind 9).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_from_union(word: Word) -> Word {
    // SAFETY: the caller transfers one tagged union owner.
    unsafe { imre_dyn_from_word(9, word) }
}

/// Converts to a closed-union word when the value's kind is in `members`, a bit set
/// indexed by concrete word kind. Returns 0 with `TypeError` pending otherwise.
///
/// # Safety
/// `word` is an owned universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_into_union(word: Word, members: u32) -> Word {
    if is_singleton(word) {
        return type_error("a member of the union", "a singleton").returning(0);
    }
    // SAFETY: the caller owns the word for this call.
    unsafe {
        let (concrete, value) = decode(word);
        if concrete.raw() >= 32 || members & (1 << concrete.raw()) == 0 {
            let actual = type_name(word);
            imre_dyn_release(word);
            return type_error("a member of the union", &actual).returning(0);
        }
        match concrete.raw() {
            1 => value + 1,
            2 => super::unions::integer(Int(extract(word, concrete, value))),
            3 => extract(word, concrete, value),
            8 => extract(word, concrete, value) | 1,
            5 => {
                let tag = object(value as *const Object)
                    .0
                    .with(|storage| match storage {
                        Storage::Exception(_) | Storage::LogRecord(_) => 3,
                        Storage::Path { .. } => 6,
                        _ => 2,
                    });
                extract(word, concrete, value) | tag
            }
            6 => extract(word, concrete, value) | 4,
            // A boxed float is exactly the union's float member.
            7 => (word & !DYN_TAG_MASK) | 2,
            10 => (value << 3) | 5,
            _ => {
                let actual = type_name(word);
                imre_dyn_release(word);
                type_error("a member of the union", &actual).returning(0)
            }
        }
    }
}

/// The class id of any value: the dense id of a compiled class, or one of the
/// reserved builtin ids. Generated code answers small ints, strings, immediates and
/// plain class instances inline and calls this for the rest.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_class_slow(word: Word) -> u32 {
    match word {
        DYN_NOT_IMPLEMENTED => return CLASS_NOT_IMPLEMENTED,
        DYN_ELLIPSIS => return CLASS_ELLIPSIS,
        _ => {}
    }
    // SAFETY: the caller roots the word.
    let (concrete, value) = unsafe { decode(word) };
    match concrete.raw() {
        0 => CLASS_NONE,
        1 => CLASS_BOOL,
        2 => CLASS_INT,
        3 => CLASS_STR,
        4 => CLASS_LIST,
        // SAFETY: the rooted object is read once without reentering.
        5 => unsafe {
            object(value as *const Object)
                .0
                .with(|storage| match storage {
                    Storage::Sequence(_) => CLASS_LIST,
                    Storage::Dictionary(_) => CLASS_DICT,
                    Storage::Set(_) => CLASS_SET,
                    Storage::Exception(_) => CLASS_EXCEPTION,
                    Storage::Path { .. } | Storage::PurePath(_) => CLASS_PATH,
                    Storage::ByteArray(_) => CLASS_BYTEARRAY,
                    _ => CLASS_OBJECT,
                })
        },
        6 => {
            // SAFETY: a rooted record owns its immutable descriptor.
            let layout = unsafe { records::descriptor(value as *const Word) };
            if layout.class_id != 0 {
                return layout.class_id;
            }
            // SAFETY: semantics are immutable compiler-emitted metadata.
            match unsafe { layout.semantics.as_ref() } {
                Some(semantics) if semantics.kind == 1 => CLASS_TUPLE,
                Some(semantics) if semantics.kind == 3 => CLASS_FUNCTION,
                Some(_) => CLASS_OBJECT,
                None => CLASS_FUNCTION,
            }
        }
        7 => CLASS_FLOAT,
        8 => CLASS_BYTES,
        10 => CLASS_ENUM,
        11 => CLASS_TYPE,
        14 => CLASS_FUNCTION,
        _ => CLASS_OBJECT,
    }
}

unsafe fn truth(concrete: WordKind, value: Word) -> Result<bool, Error> {
    // SAFETY: the caller roots the concrete value.
    unsafe {
        Ok(match concrete.raw() {
            0 => false,
            1 => value != 0,
            2 => value != 1,
            3 => !(*(value as *const Str)).is_empty(),
            4 | 5 | 10 => boxed_values::python_length(concrete, value)? != Some(0),
            6 => {
                let layout = records::descriptor(value as *const Word);
                match layout.semantics.as_ref() {
                    Some(semantics) if semantics.kind == 1 => layout.length != 0,
                    _ => true,
                }
            }
            7 => f64::from_bits(value as u64) != 0.0,
            8 => !(*(value as *const Bytes)).is_empty(),
            _ => true,
        })
    }
}

/// Python truth of a value: 0 or 1, or -1 with an error pending.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_truthy(word: Word) -> i32 {
    if word & 1 != 0 {
        return i32::from(word != 1);
    }
    match word {
        DYN_NONE | DYN_FALSE => 0,
        DYN_TRUE | DYN_NOT_IMPLEMENTED | DYN_ELLIPSIS => 1,
        _ => {
            // SAFETY: the caller roots the word.
            let result = unsafe {
                let (concrete, value) = decode(word);
                truth(concrete, value)
            };
            result.map_or_else(|error| error.returning(-1), i32::from)
        }
    }
}

/// Structural equality of two rooted universal words, as `==` on builtin values:
/// `1 == 1.0 == True`, sequences compare element by element, class instances compare
/// by identity unless their class generates equality.
///
/// # Safety
/// Both words are rooted universal words.
pub(super) unsafe fn try_equal(left: Word, right: Word) -> Result<bool, Error> {
    if is_singleton(left) || is_singleton(right) {
        return Ok(left == right);
    }
    if left == right && (left & 1 != 0 || left & DYN_TAG_MASK != DYN_TAG_OBJECT) {
        return Ok(true);
    }
    // SAFETY: the caller roots both words throughout the comparison.
    unsafe { boxed_values::try_equal(decode(left), decode(right)) }
}

/// Python `==`: 0 or 1, or -1 with an error pending.
///
/// # Safety
/// Both words are rooted universal words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_equal(left: Word, right: Word) -> i32 {
    // SAFETY: forwarded contract.
    unsafe { try_equal(left, right) }.map_or_else(|error| error.returning(-1), i32::from)
}

/// CPython's hash of a double, so equal ints and floats hash alike.
fn float_hash(value: f64) -> i64 {
    use crate::python_hash::{INF, MODULUS};
    if !value.is_finite() {
        return if value.is_nan() {
            0
        } else if value > 0.0 {
            INF
        } else {
            -INF
        };
    }
    if value == 0.0 {
        return 0;
    }
    let bits = value.abs().to_bits();
    let raw_exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1_u64 << 52) - 1);
    // value = mantissa * 2^exponent with mantissa an integer below 2^53.
    let (mantissa, mut exponent) = if raw_exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1_u64 << 52), raw_exponent - 1075)
    };
    let modulus = MODULUS as u64;
    let mut hash = mantissa % modulus;
    exponent = exponent.rem_euclid(61);
    // 2^61 is 1 modulo the Mersenne prime, so a shift is a rotation of 61 bits.
    hash = ((hash << exponent) & modulus) | (hash >> (61 - exponent));
    if hash >= modulus {
        hash -= modulus;
    }
    let signed = if value < 0.0 {
        -(hash as i64)
    } else {
        hash as i64
    };
    if signed == -1 { -2 } else { signed }
}

unsafe fn try_hash(concrete: WordKind, value: Word) -> Result<i64, Error> {
    const NONE_HASH: i64 = 0xFCA8_6420;
    let unhashable = |name: &str| {
        Err(Error::new(
            Kind::TypeError,
            format!("unhashable type: '{name}'"),
        ))
    };
    // SAFETY: the caller roots the concrete value and everything it owns.
    unsafe {
        Ok(match concrete.raw() {
            0 => NONE_HASH,
            1 => value as i64,
            2 => crate::python_hash::integer_hash(&Int::borrow(value)),
            3 => crate::python_hash::text(&*(value as *const Str)),
            4 => return unhashable("list"),
            5 => {
                let name = object(value as *const Object)
                    .0
                    .with(|storage| match storage {
                        Storage::Sequence(_) => Some("list"),
                        Storage::Dictionary(_) => Some("dict"),
                        Storage::Set(_) => Some("set"),
                        Storage::ByteArray(_) => Some("bytearray"),
                        Storage::Deque(_) => Some("collections.deque"),
                        _ => None,
                    });
                match name {
                    Some(name) => return unhashable(name),
                    None => (value >> 4) as i64,
                }
            }
            6 => {
                let layout = records::descriptor(value as *const Word);
                if !layout.semantics.as_ref().is_some_and(|s| s.kind == 1) {
                    return Ok((value >> 4) as i64);
                }
                // CPython's tuple hash (xxHash-style accumulation).
                const PRIME_1: u64 = 11_400_714_785_074_694_791;
                const PRIME_2: u64 = 14_029_467_366_897_019_727;
                const PRIME_5: u64 = 2_870_177_450_012_600_261;
                let mut accumulator = PRIME_5;
                for index in 0..crate::usize_of(layout.length) {
                    let (item_kind, item) = boxed_values::tuple_item(value, index);
                    let lane = try_hash(item_kind, item)? as u64;
                    accumulator = accumulator.wrapping_add(lane.wrapping_mul(PRIME_2));
                    accumulator = accumulator.rotate_left(31);
                    accumulator = accumulator.wrapping_mul(PRIME_1);
                }
                accumulator =
                    accumulator.wrapping_add(layout.length as u64 ^ (PRIME_5 ^ 3_527_539));
                if accumulator == u64::MAX {
                    1_546_275_796
                } else {
                    accumulator as i64
                }
            }
            7 => float_hash(f64::from_bits(value as u64)),
            8 => crate::python_hash::bytes(&*(value as *const Bytes)),
            _ => (value >> 3) as i64,
        })
    }
}

/// Python `hash()`. Returns 1 and writes the hash, or 0 with `TypeError` pending for
/// an unhashable value.
///
/// # Safety
/// `word` is a rooted universal word and `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_hash(word: Word, out: *mut i64) -> u32 {
    let result = if is_singleton(word) {
        Ok(word as i64)
    } else {
        // SAFETY: the caller roots the word.
        unsafe {
            let (concrete, value) = decode(word);
            try_hash(concrete, value)
        }
    };
    match result {
        Ok(hash) => {
            // SAFETY: the caller supplies a writable result slot.
            unsafe { out.write(hash) };
            1
        }
        Err(error) => error.returning(0),
    }
}

/// Python `len()`: the length, or -1 with `TypeError` pending.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_len(word: Word) -> isize {
    // SAFETY: the caller roots the word.
    let length = unsafe {
        if is_singleton(word) {
            Ok(None)
        } else {
            let (concrete, value) = decode(word);
            if concrete.raw() == 6
                && records::descriptor(value as *const Word)
                    .semantics
                    .as_ref()
                    .is_none_or(|semantics| semantics.kind != 1)
            {
                Ok(None)
            } else {
                boxed_values::python_length(concrete, value)
            }
        }
    };
    match length {
        Ok(Some(length)) => length as isize,
        Ok(None) => {
            // SAFETY: the word is still rooted by the caller.
            let name = unsafe { type_name(word) };
            Error::new(
                Kind::TypeError,
                format!("object of type '{name}' has no len()"),
            )
            .returning(-1)
        }
        Err(error) => error.returning(-1),
    }
}

unsafe fn text(word: Word, repr: bool) -> *const Str {
    if let Some(name) = constant_name(word) {
        return super::exceptions::finish_display(super::exceptions::rendered(Str::const_new(
            name,
        )));
    }
    // SAFETY: the caller roots the word across any display callback.
    unsafe {
        let (concrete, value) = decode(word);
        boxed_values::checked_text(concrete, value, repr)
    }
}

/// Python `str()`: an owned string, or null with an error pending.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_str(word: Word) -> *const Str {
    // SAFETY: forwarded contract.
    unsafe { text(word, false) }
}

/// Python `repr()`: an owned string, or null with an error pending.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_repr(word: Word) -> *const Str {
    // SAFETY: forwarded contract.
    unsafe { text(word, true) }
}

/// `type(value).__name__` as an owned string.
///
/// # Safety
/// `word` is a rooted universal word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_type_name(word: Word) -> *const Str {
    // SAFETY: the caller roots the word.
    let name = unsafe { type_name(word) };
    StrOwner::into_raw(StrOwner::new(Str::from(name.as_ref())))
}

/// # Safety
/// `data` and `length` describe readable UTF-8 emitted by the compiler.
unsafe fn name<'a>(data: *const u8, length: Word) -> &'a str {
    // SAFETY: the compiler emits valid UTF-8 identifiers and messages.
    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(data, crate::usize_of(length))) }
}

/// Whether the value certainly has no attribute `name`, given that no compiled class
/// of the program answered for it. An instance of a compiled class has exactly the
/// members of its class besides the special names every object has. A builtin scalar
/// or container lacks every name outside the builtin member table. Anything else,
/// such as an exception, a path or a function, is not decided here.
///
/// # Safety
/// `word` is a rooted universal word.
unsafe fn lacks(word: Word, name: &str) -> bool {
    if name.starts_with("__") && name.ends_with("__") {
        return false;
    }
    // SAFETY: the caller roots the word.
    match unsafe { imre_dyn_class_slow(word) } {
        class if class < BUILTIN_CLASS_BASE => true,
        CLASS_NONE | CLASS_BOOL | CLASS_INT | CLASS_FLOAT | CLASS_STR | CLASS_BYTES
        | CLASS_LIST | CLASS_DICT | CLASS_SET | CLASS_FROZENSET => {
            members::BUILTIN_MEMBERS.binary_search(&name).is_err()
        }
        _ => false,
    }
}

/// # Safety
/// `word` is a rooted universal word.
unsafe fn undecided(word: Word, name: &str) -> Error {
    // SAFETY: the caller roots the word.
    let owner = unsafe { type_name(word) };
    Error::new(
        Kind::TypeError,
        format!("dynamic lookup of attribute '{name}' on '{owner}' object is unsupported"),
    )
}

/// `AttributeError: 'T' object has no attribute 'name'` for a value that certainly
/// lacks the attribute, and `TypeError` for one this lookup cannot decide.
///
/// # Safety
/// `word` is a rooted universal word.
unsafe fn attribute_error(word: Word, name: &str) -> Error {
    // SAFETY: the caller roots the word.
    unsafe {
        if lacks(word, name) {
            Error::new(
                Kind::AttributeError,
                format!("'{}' object has no attribute '{}'", type_name(word), name),
            )
        } else {
            undecided(word, name)
        }
    }
}

/// The error for a write to attribute `name` that no compiled class of the program
/// stores for this value. A builtin scalar or container takes no new attribute; an
/// instance of a compiled class would take one in Python, which fixed layouts cannot.
///
/// # Safety
/// `word` is a rooted universal word.
unsafe fn store_error(word: Word, name: &str) -> Error {
    // SAFETY: the caller roots the word.
    unsafe {
        let owner = type_name(word);
        match imre_dyn_class_slow(word) {
            CLASS_NONE | CLASS_BOOL | CLASS_INT | CLASS_FLOAT | CLASS_STR | CLASS_BYTES
            | CLASS_LIST | CLASS_DICT | CLASS_SET | CLASS_FROZENSET => Error::new(
                Kind::AttributeError,
                format!(
                    "'{owner}' object has no attribute '{name}' and no __dict__ for setting new attributes"
                ),
            ),
            _ => Error::new(
                Kind::TypeError,
                format!("dynamic store of attribute '{name}' on '{owner}' object is unsupported"),
            ),
        }
    }
}

/// # Safety
/// `text` is a rooted string.
unsafe fn computed<'a>(text: *const Str) -> &'a str {
    // SAFETY: the caller roots the string for the call.
    unsafe { (*text).as_str() }
}

/// Raises the error of a read of attribute `name` that no compiled class answered.
///
/// # Safety
/// `word` is a rooted universal word; the name is compiler-emitted UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_attribute_error(word: Word, data: *const u8, length: Word) {
    // SAFETY: the caller roots the word and owns the static name bytes.
    unsafe { attribute_error(word, name(data, length)) }.raise();
}

/// The same for a name the program computed.
///
/// # Safety
/// `word` is a rooted universal word and `text` a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_attribute_error_named(word: Word, text: *const Str) {
    // SAFETY: the caller roots both operands.
    unsafe { attribute_error(word, computed(text)) }.raise();
}

/// Raises the error of a write to attribute `name` that no compiled class stores.
///
/// # Safety
/// `word` is a rooted universal word; the name is compiler-emitted UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_store_error(word: Word, data: *const u8, length: Word) {
    // SAFETY: the caller roots the word and owns the static name bytes.
    unsafe { store_error(word, name(data, length)) }.raise();
}

/// The same for a name the program computed.
///
/// # Safety
/// `word` is a rooted universal word and `text` a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_store_error_named(word: Word, text: *const Str) {
    // SAFETY: the caller roots both operands.
    unsafe { store_error(word, computed(text)) }.raise();
}

/// Returns when the value certainly has no attribute `name`; otherwise leaves
/// `TypeError` pending. The miss path of `hasattr` and of `getattr` with a default.
///
/// # Safety
/// `word` is a rooted universal word; the name is compiler-emitted UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_absent(word: Word, data: *const u8, length: Word) {
    // SAFETY: the caller roots the word and owns the static name bytes.
    unsafe {
        let name = name(data, length);
        if !lacks(word, name) {
            undecided(word, name).raise();
        }
    }
}

/// The same for a name the program computed.
///
/// # Safety
/// `word` is a rooted universal word and `text` a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_absent_named(word: Word, text: *const Str) {
    // SAFETY: the caller roots both operands.
    unsafe {
        let name = computed(text);
        if !lacks(word, name) {
            undecided(word, name).raise();
        }
    }
}

/// Raises `TypeError` for an attribute the value has but a lookup by name cannot
/// produce, such as a method value.
///
/// # Safety
/// `word` is a rooted universal word; the name is compiler-emitted UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_undecided(word: Word, data: *const u8, length: Word) {
    // SAFETY: the caller roots the word and owns the static name bytes.
    unsafe { undecided(word, name(data, length)) }.raise();
}

/// Raises `TypeError: expected <expected>, got <type of word>`.
///
/// # Safety
/// `word` is a rooted universal word; the text is compiler-emitted UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dyn_type_error(word: Word, data: *const u8, length: Word) {
    // SAFETY: the caller roots the word and owns the static text bytes.
    let error = unsafe { type_error(name(data, length), &type_name(word)) };
    error.raise();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{imre_error_pending, imre_error_take};
    use crate::objects::records::{
        RecordDescriptor, RecordSemantics, imre_record_new, imre_record_release,
    };
    use num_bigint::BigInt;

    fn small(value: i64) -> Word {
        Int::small(value).unwrap().into_raw()
    }

    fn string(text: &str) -> Word {
        StrOwner::into_raw(StrOwner::new(Str::from(text))) as Word
    }

    fn clear_error() {
        assert_eq!(imre_error_pending(), 1);
        let error = imre_error_take();
        // SAFETY: take transfers one owned exception.
        drop(unsafe { crate::ObjectOwner::from_raw(error) });
    }

    #[test]
    fn a_missing_attribute_is_decided_only_for_types_with_known_members() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            assert!(lacks(small(5), "radius"));
            assert!(!lacks(small(5), "real"), "an int has it");
            assert!(
                !lacks(small(5), "upper"),
                "one table serves every builtin type"
            );
            assert!(!lacks(small(5), "__class__"));
            assert!(lacks(DYN_NONE, "radius"));
            let word = imre_dyn_from_word(3, string("word"));
            assert!(lacks(word, "radius"));
            assert!(!lacks(word, "upper"));

            imre_dyn_absent(word, "radius".as_ptr(), 6);
            assert_eq!(imre_error_pending(), 0);
            imre_dyn_absent(word, "upper".as_ptr(), 5);
            clear_error();
            imre_dyn_attribute_error(word, "radius".as_ptr(), 6);
            clear_error();
            imre_dyn_store_error(word, "radius".as_ptr(), 6);
            clear_error();
            imre_dyn_undecided(word, "radius".as_ptr(), 6);
            clear_error();

            let name = string("radius") as *const Str;
            imre_dyn_absent_named(word, name);
            assert_eq!(imre_error_pending(), 0);
            imre_dyn_attribute_error_named(word, name);
            clear_error();
            imre_dyn_store_error_named(word, name);
            clear_error();
            StrOwner::decrement_strong_count(name);
            imre_dyn_release(word);
        }
    }

    /// Converts out to `target` and returns the word; panics on a mismatch.
    unsafe fn into(word: Word, target: u32) -> Word {
        let mut out = Word::MAX;
        // SAFETY: the caller owns `word`.
        assert_eq!(unsafe { imre_dyn_into_word(word, target, &mut out) }, 1);
        out
    }

    #[test]
    fn small_ints_strings_and_immediates_have_inline_forms() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            let seven = imre_dyn_from_word(2, small(7));
            assert_eq!(seven, small(7), "a small int converts with no instruction");
            assert_eq!(imre_dyn_class_slow(seven), CLASS_INT);
            assert_eq!(into(seven, 2), small(7));

            assert_eq!(imre_dyn_from_word(0, 0), DYN_NONE);
            assert_eq!(imre_dyn_from_word(1, 0), DYN_FALSE);
            assert_eq!(imre_dyn_from_word(1, 1), DYN_TRUE);
            assert_eq!(imre_dyn_class_slow(DYN_NONE), CLASS_NONE);
            assert_eq!(imre_dyn_class_slow(DYN_TRUE), CLASS_BOOL);
            assert_eq!(
                imre_dyn_class_slow(DYN_NOT_IMPLEMENTED),
                CLASS_NOT_IMPLEMENTED
            );
            assert_eq!(into(DYN_TRUE, 1), 1);
            assert_eq!(into(DYN_FALSE, 1 | NULLABLE), 1, "optional bool False is 1");
            assert_eq!(
                into(DYN_NONE, 3 | NULLABLE),
                0,
                "None is the absent optional"
            );
            assert_eq!(into(DYN_TRUE, 2), small(1), "bool is accepted as an int");

            let text = string("word");
            let word = imre_dyn_from_word(3, text);
            assert_eq!(word, text | DYN_TAG_STR, "a str converts with one or");
            assert_eq!(imre_dyn_class_slow(word), CLASS_STR);
            imre_dyn_retain(word);
            assert_eq!(into(word, 3), text);
            imre_dyn_release(word);
            assert_eq!((*(text as *const Str)).as_str(), "word");
            StrOwner::decrement_strong_count(text as *const Str);

            // An absent optional str is None; a present one is the str itself.
            assert_eq!(imre_dyn_from_word(3 | NULLABLE, 0), DYN_NONE);
            let present = string("here");
            let word = imre_dyn_from_word(3 | NULLABLE, present);
            assert_eq!(word, present | DYN_TAG_STR);
            imre_dyn_release(word);
        }
    }

    #[test]
    fn floats_bytes_and_big_ints_ride_in_a_box_and_round_trip() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            let half = imre_dyn_from_float(0.5);
            assert_eq!(half & DYN_TAG_MASK, DYN_TAG_OBJECT);
            assert_eq!(imre_dyn_class_slow(half), CLASS_FLOAT);
            assert_eq!(imre_dyn_truthy(half), 1);
            imre_dyn_retain(half);
            let mut out = 0.0;
            assert_eq!(imre_dyn_into_float(half, &mut out), 1);
            assert_eq!(out, 0.5);
            assert_eq!(f64::from_bits(into(half, 7) as u64), 0.5);

            let mut out = 0.0;
            assert_eq!(imre_dyn_into_float(small(3), &mut out), 1);
            assert_eq!(out, 3.0, "a float target accepts an int");

            let big = Int::new(BigInt::from(1_u128 << 100)).into_raw();
            let word = imre_dyn_from_word(2, big);
            assert_eq!(word & DYN_TAG_MASK, DYN_TAG_OBJECT);
            assert_eq!(imre_dyn_class_slow(word), CLASS_INT);
            let back = Int(into(word, 2));
            assert_eq!(*back.big(), BigInt::from(1_u128 << 100));

            let bytes = crate::BytesOwner::into_raw(crate::BytesOwner::new(vec![1_u8, 2])) as Word;
            let word = imre_dyn_from_word(8, bytes);
            assert_eq!(imre_dyn_class_slow(word), CLASS_BYTES);
            assert_eq!(imre_dyn_len(word), 2);
            let back = into(word, 8);
            assert_eq!(back, bytes);
            crate::release_bytes(back as *const Bytes);
        }
    }

    #[test]
    fn a_boxed_inline_value_unwraps_to_its_canonical_word() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            // An ObjectValue box of a small int is the inline int once it is Dyn.
            let view = boxed_values::imre_box_value(2, small(41));
            assert_eq!(imre_dyn_from_object(view), small(41));
            let view = boxed_values::imre_box_value(1, 1);
            assert_eq!(imre_dyn_from_object(view), DYN_TRUE);
            let view = boxed_values::imre_box_value(0, 0);
            assert_eq!(imre_dyn_from_object(view), DYN_NONE);

            let text = string("boxed");
            let view = boxed_values::imre_box_value(3, text);
            let word = imre_dyn_from_object(view);
            assert_eq!(word, text | DYN_TAG_STR, "the str itself, not the box");
            imre_dyn_release(word);
            StrOwner::decrement_strong_count(text as *const Str);

            // A float has no inline form: the box is kept and is a valid ObjectValue.
            let view = boxed_values::imre_box_value(7, 1.5_f64.to_bits() as Word);
            let word = imre_dyn_from_object(view);
            assert_eq!(word, view as Word | DYN_TAG_OBJECT);
            assert_eq!(imre_dyn_into_object(word), view);
            drop(crate::ObjectOwner::from_raw(view));

            // Boxing for an ObjectValue interface and back is the identity on values.
            let view = imre_dyn_into_object(small(9));
            assert_eq!(imre_dyn_from_object(view), small(9));
        }
    }

    #[test]
    fn records_are_their_own_word_and_report_their_class_id() {
        let name = b"Point";
        let semantics = RecordSemantics {
            kind: 0,
            flags: 0,
            name: name.as_ptr(),
            name_len: name.len(),
            qualified_name: name.as_ptr(),
            qualified_name_len: name.len(),
            fields: std::ptr::null(),
        };
        let kinds = [DYN_WORD_KIND, DYN_WORD_KIND];
        let layout = RecordDescriptor {
            class_id: 12,
            length: 2,
            kinds: kinds.as_ptr(),
            semantics: &semantics,
        };
        // SAFETY: the stack descriptor outlives the record; fields are owned words.
        unsafe {
            let record = imre_record_new(&layout);
            let text = string("held by a field");
            record.write(text | DYN_TAG_STR);
            record.add(1).write(small(5));
            let word = imre_dyn_from_word(6, record as Word);
            assert_eq!(word, record as Word, "a class instance converts for free");
            assert_eq!(imre_dyn_class_slow(word), 12);
            assert_eq!(imre_dyn_truthy(word), 1);
            assert_eq!(imre_dyn_equal(word, word), 1);
            assert_eq!(imre_dyn_equal(word, small(5)), 0);
            assert_eq!(&*type_name(word), "Point");
            imre_dyn_retain(word);
            imre_dyn_release(word);

            let missing = b"colour";
            imre_dyn_attribute_error(word, missing.as_ptr(), missing.len());
            clear_error();

            // A failed conversion consumes the word and leaves TypeError pending.
            imre_dyn_retain(word);
            let mut out = 0;
            assert_eq!(imre_dyn_into_word(word, 3, &mut out), 0);
            clear_error();

            // Releasing the record releases its universal fields by tag.
            StrOwner::increment_strong_count(text as *const Str);
            imre_record_release(record);
            assert_eq!((*(text as *const Str)).as_str(), "held by a field");
            StrOwner::decrement_strong_count(text as *const Str);
        }
    }

    #[test]
    fn equality_and_hash_agree_across_one_one_point_zero_and_true() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            let one = small(1);
            let float_one = imre_dyn_from_float(1.0);
            assert_eq!(imre_dyn_equal(one, float_one), 1);
            assert_eq!(imre_dyn_equal(float_one, one), 1);
            assert_eq!(imre_dyn_equal(one, DYN_TRUE), 1);
            assert_eq!(imre_dyn_equal(DYN_TRUE, float_one), 1);
            assert_eq!(imre_dyn_equal(one, DYN_NONE), 0);
            assert_eq!(imre_dyn_equal(DYN_NONE, DYN_NONE), 1);
            assert_eq!(imre_dyn_equal(DYN_FALSE, small(0)), 1);
            let (mut a, mut b, mut c) = (0, 0, 0);
            assert_eq!(imre_dyn_hash(one, &mut a), 1);
            assert_eq!(imre_dyn_hash(float_one, &mut b), 1);
            assert_eq!(imre_dyn_hash(DYN_TRUE, &mut c), 1);
            assert_eq!((a, b, c), (1, 1, 1));
            imre_dyn_release(float_one);

            let nan = imre_dyn_from_float(f64::NAN);
            assert_eq!(imre_dyn_equal(nan, nan), 0, "NaN is not equal to itself");
            imre_dyn_release(nan);

            let left = imre_dyn_from_word(3, string("same"));
            let right = imre_dyn_from_word(3, string("same"));
            assert_eq!(imre_dyn_equal(left, right), 1);
            assert_eq!(imre_dyn_equal(left, one), 0);
            let (mut a, mut b) = (0, 0);
            assert_eq!(imre_dyn_hash(left, &mut a), 1);
            assert_eq!(imre_dyn_hash(right, &mut b), 1);
            assert_eq!(a, b);
            imre_dyn_release(left);
            imre_dyn_release(right);

            assert_eq!(float_hash(0.5), 1 << 60);
            assert_eq!(float_hash(-1.0), -2);
            assert_eq!(float_hash(2.0_f64.powi(61)), 1);
        }
    }

    #[test]
    fn text_truth_and_length_follow_python() {
        // SAFETY: every word below is owned by this test and released once.
        unsafe {
            let render = |word: Word, repr: bool| {
                let text = if repr {
                    imre_dyn_repr(word)
                } else {
                    imre_dyn_str(word)
                };
                assert!(!text.is_null());
                StrOwner::from_raw(text).as_str().to_owned()
            };
            assert_eq!(render(small(-3), false), "-3");
            assert_eq!(render(DYN_NONE, false), "None");
            assert_eq!(render(DYN_TRUE, true), "True");
            assert_eq!(render(DYN_NOT_IMPLEMENTED, true), "NotImplemented");
            let text = imre_dyn_from_word(3, string("it's"));
            assert_eq!(render(text, false), "it's");
            assert_eq!(render(text, true), "\"it's\"");
            assert_eq!(imre_dyn_len(text), 4);
            assert_eq!(imre_dyn_truthy(text), 1);
            imre_dyn_release(text);
            let empty = imre_dyn_from_word(3, string(""));
            assert_eq!(imre_dyn_truthy(empty), 0);
            imre_dyn_release(empty);
            let half = imre_dyn_from_float(2.5);
            assert_eq!(render(half, true), "2.5");
            imre_dyn_release(half);
            assert_eq!(imre_dyn_truthy(small(0)), 0);
            assert_eq!(imre_dyn_truthy(small(2)), 1);
            assert_eq!(imre_dyn_truthy(DYN_NONE), 0);

            assert_eq!(imre_dyn_len(small(1)), -1);
            clear_error();
            let name = StrOwner::from_raw(imre_dyn_type_name(DYN_NONE));
            assert_eq!(name.as_str(), "NoneType");
        }
    }
}
