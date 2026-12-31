//! Owning, type-erased views of native Python scalars, sequences, and eligible dataclasses.
use super::exceptions::{Error, Rendered, finish_display, rendered};
use super::words::WordKind;
use super::{Bytes, Object, Storage, StorageCell, Str, object, records, values};
use crate::Int;
use crate::StrOwner;
use crate::Word;
use num_traits::ToPrimitive;

// A tuple may store an optional scalar in its nullable representation. Views
// expose the contained Python value, not the slot's storage tag.
/// # Safety
/// The word is rooted and has the native representation given by its tag.
pub(super) unsafe fn concrete(kind: WordKind, word: Word) -> (WordKind, Word) {
    if kind.raw() & crate::objects::words::NULLABLE == 0 {
        if kind.raw() == 9 {
            let (mut word, member) = super::unions::member(word);
            if member.raw() == 2 && word & 1 == 0 {
                // Some immediate integers need aligned union storage.
                // SAFETY: the union roots the untagged integer until acquisition.
                if let Some(small) = unsafe { Int::borrow(word) }
                    .big()
                    .to_i64()
                    .and_then(Int::small)
                {
                    word = small.into_raw();
                }
            }
            // SAFETY: the tagged union owns its concrete member throughout this borrow.
            return unsafe { concrete(member, word) };
        }
        if kind.raw() == 5 {
            // SAFETY: kind 5 denotes a rooted native object supplied by a typed caller.
            let projected = unsafe {
                object(word as *const Object)
                    .0
                    .with(super::exceptions::projected_word)
            };
            return projected.unwrap_or((kind, word));
        }
        return (kind, word);
    }
    if word == 0 {
        return (WordKind::new(0), 0);
    }
    let base = WordKind::new(kind.raw() & !crate::objects::words::NULLABLE);
    let value = match base.raw() {
        1 => word - 1,
        // SAFETY: a present nullable float points to its rooted boxed f64.
        7 => unsafe { (*(word as *const f64)).to_bits() as Word },
        _ => word,
    };
    // SAFETY: a present option owns the concrete representation extracted above.
    unsafe { concrete(base, value) }
}

/// Reads one statically described field; this works for both inline and shared record storage.
pub(super) unsafe fn tuple_item(tuple: Word, index: usize) -> (WordKind, Word) {
    let ptr = tuple as *const Word;
    // SAFETY: the caller roots a tuple and proves index is in its descriptor.
    unsafe {
        let kind = WordKind::new(*records::descriptor(ptr).kinds.add(index));
        concrete(kind, kind.read_record_field(ptr.add(index)))
    }
}

pub(super) fn word_text(kind: WordKind, word: Word, repr: bool) -> Rendered {
    // SAFETY: the caller roots the concrete argument and releases storage borrows
    // before display. Only the outer value receives str; its container members get repr.
    unsafe {
        if !repr {
            match kind.raw() {
                3 => return Ok(StrOwner::acquire_word(word)),
                6 => {
                    let descriptor = records::descriptor(word as *const Word);
                    if let Some((method, needs_frame)) = descriptor.str_method() {
                        let call = || method.call(kind.acquire(word));
                        let text = if needs_frame {
                            crate::sys::with_recursion_frame(call).ok_or(std::fmt::Error)?
                        } else {
                            call()
                        };
                        return super::exceptions::display_result(text);
                    }
                    if descriptor.has_uncompiled_str() {
                        return rendered(word_repr(kind, word)?.into());
                    }
                }
                5 if object(word as *const Object)
                    .0
                    .with(|s| matches!(s, Storage::Exception(_))) =>
                {
                    let text = super::exceptions::imre_exception_message(word as *const Object);
                    return super::exceptions::display_result(text);
                }
                _ => {}
            }
        }
        let mut out = String::new();
        let mut writer = values::ReprWriter(&mut out);
        if repr || !write_string_value(&mut writer, kind, word)? {
            values::try_write_argument_repr(&mut writer, word, kind)?;
        }
        rendered(out.into())
    }
}

/// Write the string form of a rooted value whose display differs from its repr.
pub(super) fn write_string_value(
    out: &mut values::ReprWriter<'_>,
    kind: WordKind,
    word: Word,
) -> Result<bool, std::fmt::Error> {
    use std::fmt::Write as _;
    match kind.raw() {
        3 => {
            // SAFETY: the caller roots this exact string throughout the write.
            out.write_str(unsafe { &*(word as *const Str) }.as_str())?;
        }
        5 => {
            // SAFETY: the object and its path text live throughout this borrow.
            return unsafe {
                object(word as *const Object).0.with(|s| {
                    let text = match s {
                        Storage::Json(view) => view.display_text(),
                        Storage::Document(value) => value.display_text(),
                        Storage::Path { .. } | Storage::PurePath(_) => Some(s.path()),
                        _ => None,
                    };
                    if let Some(text) = text {
                        out.write_str(text)?;
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                })
            };
        }
        10 => super::string_enums::write_display(out, word)?,
        _ => return Ok(false),
    }
    Ok(true)
}

/// Render directly into the buffer used by a short-lived consumer such as stderr.
pub(super) fn word_repr(kind: WordKind, word: Word) -> Result<String, std::fmt::Error> {
    let mut result = String::new();
    // SAFETY: callers retain this exact value throughout structural formatting.
    unsafe { values::try_write_repr(&mut values::ReprWriter(&mut result), word, kind) }?;
    Ok(result)
}

/// Transfer the formatted string only after all visited fields and callbacks succeed.
pub(super) unsafe fn checked_text(kind: WordKind, word: Word, repr: bool) -> *const Str {
    finish_display(word_text(kind, word, repr))
}

/// Project a concrete Python scalar or tuple into an owning object value.
///
/// # Safety
/// The caller roots the word with the indicated concrete representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_box_value(kind: u32, word: Word) -> *const Object {
    // SAFETY: the caller supplies the rooted word with this exact representation.
    let (kind, word) = unsafe { concrete(WordKind::new(kind), word) };
    // SAFETY: normalization preserves the rooted value supplied by the ABI.
    let boxed = unsafe { kind.acquire(word) };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ObjectValue(boxed),
    ))))
}

/// Order a boxed value against one exact builtin number. The compiler
/// admits no user rich-comparison methods into this erased record domain.
/// Keep the original operand order for exceptions and unordered floats.
///
/// # Safety
/// The caller roots the boxed view and the concrete bool, int or float
/// word of the indicated kind, and checks the pending error on return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_number_order(
    value: *const Object,
    kind: u32,
    word: usize,
    op: u32,
    reversed: u32,
) -> u32 {
    let symbol = match op {
        0 => "<",
        1 => "<=",
        2 => ">",
        3 => ">=",
        _ => unreachable!("numeric order operator"),
    };
    let invalid = |name: &str| {
        let number = match kind {
            1 => "bool",
            2 => "int",
            7 => "float",
            _ => unreachable!("concrete number"),
        };
        let (a, b) = if reversed == 0 {
            (name, number)
        } else {
            (number, name)
        };
        Error::new(
            super::exceptions::Kind::TypeError,
            format!("'{symbol}' not supported between instances of '{a}' and '{b}'"),
        )
        .returning(0)
    };
    // SAFETY: the immutable view retains the source member during inspection.
    let owner = unsafe { object(value) };
    if let Some(name) = super::errno::with_nonscalar_member(owner, |member| member.type_name()) {
        return invalid(name);
    }
    // SAFETY: the caller retains this scalar or boxed view throughout the call.
    let (tag, payload) = unsafe { super::exceptions::exit_word(value) };
    if !matches!(tag.raw(), 1 | 2 | 7) {
        // SAFETY: the view owns its payload through this diagnostic.
        let name = unsafe { super::exceptions::word_type_name(tag, payload) };
        return invalid(&name);
    }
    // A bool is a numeric 0 or 1. Its integer representation is immediate.
    let number = |tag: u32, bits: usize| {
        if tag == 1 {
            (2, (bits << 1) | 1)
        } else {
            (tag, bits)
        }
    };
    let mut a = number(tag.raw(), payload);
    let mut b = number(kind, word);
    if reversed != 0 {
        std::mem::swap(&mut a, &mut b);
    }
    let float = |bits: usize| f64::from_bits(bits as u64);
    // SAFETY: the validated tags identify canonical integer words or
    // unboxed double bits. Neither comparison consumes its operands.
    let ordering = unsafe {
        match (a.0, b.0) {
            (2, 2) => crate::imre_int_compare(a.1, b.1),
            (2, 7) => crate::floats::imre_int_float_compare(a.1, float(b.1)),
            (7, 2) => -crate::floats::imre_int_float_compare(b.1, float(a.1)),
            (7, 7) => match float(a.1).partial_cmp(&float(b.1)) {
                Some(cmp) => cmp as i32,
                None => return 0,
            },
            _ => unreachable!("two checked numbers"),
        }
    };
    // Mixed comparisons return 2 for NaN (-2 after reversal).
    u32::from(match op {
        0 => ordering == -1,
        1 => (-1..=0).contains(&ordering),
        2 => ordering == 1,
        3 => (0..=1).contains(&ordering),
        _ => unreachable!(),
    })
}

/// Compare class selectors without allocating another tagged wrapper.
/// Only class handles compare their qualified names. Instance records
/// compare their original addresses and never invoke __eq__.
///
/// # Safety
/// The compiler roots both operands and supplies only class handles,
/// records and nullable or tagged views of these owners.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_class_selector_is(ka: u32, a: usize, kb: u32, b: usize) -> i32 {
    // SAFETY: the caller roots both selectors until this comparison completes.
    let ((ka, a), (kb, b)) = unsafe {
        (
            concrete(WordKind::new(ka), a),
            concrete(WordKind::new(kb), b),
        )
    };
    i32::from(
        ka == kb
            && (a == b
                || (ka.raw() == 11 && {
                    // SAFETY: kind 11 holds a rooted class name on both sides.
                    unsafe { *(a as *const Str) == *(b as *const Str) }
                })),
    )
}

/// Return the qualified name used by the compiler's native class values.
/// This reads the payload's nominal metadata without invoking Python code.
///
/// # Safety
/// The caller roots the erased value and registers any enum class names.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_class(value: *const Object) -> *const Str {
    // SAFETY: the payload remains borrowed from the caller's rooted view.
    let (kind, word) = unsafe { concrete(WordKind::OBJECT, value as usize) };
    if kind.raw() == 10 {
        return StrOwner::into_raw(super::string_enums::class_owner(word));
    }
    // SAFETY: read only the matching concrete layout. A record's immutable
    // UTF-8 metadata outlives this call, including its copy below.
    let qualified = unsafe {
        match kind.raw() {
            5 => object(word as *const Object).0.with(|storage| {
                if let Storage::Exception(error) = storage {
                    return Some(error.nominal_name());
                }
                match storage {
                    Storage::Path { .. } => Some(if cfg!(windows) {
                        "pathlib.WindowsPath"
                    } else {
                        "pathlib.PosixPath"
                    }),
                    Storage::PurePath(path) => Some(if path.class() == "PureWindowsPath" {
                        "pathlib.PureWindowsPath"
                    } else {
                        "pathlib.PurePosixPath"
                    }),
                    Storage::ModuleMember(member) => Some(member.type_name()),
                    Storage::Syntax(view) => Some(view.class_name()),
                    _ => storage.mapping_or_set_class(),
                }
                .map(std::borrow::Cow::Borrowed)
            }),
            6 => records::descriptor(word as *const usize)
                .semantics
                .as_ref()
                .filter(|s| s.qualified_name_len != 0 && !s.qualified_name.is_null())
                .map(|s| {
                    std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                        s.qualified_name,
                        s.qualified_name_len,
                    ))
                })
                .map(std::borrow::Cow::Borrowed),
            _ => None,
        }
    };
    let name = qualified.unwrap_or_else(|| {
        // SAFETY: the concrete scalar or remaining built-in is still rooted.
        unsafe { super::exceptions::word_type_name(kind, word) }
    });
    let class = StrOwner::try_new(Str::new(name.as_ref()))
        .ok()
        .and_then(|name| crate::sys::try_intern_owner(&name))
        .map(StrOwner::into_raw)
        .ok_or_else(Error::allocation);
    super::finish(class, std::ptr::null())
}

/// Return the one-based canonical member for a boxed enum, else zero.
///
/// # Safety
/// The caller roots the erased view throughout this inspection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_enum_tag(value: *const Object) -> usize {
    // SAFETY: the view owns the original payload during projection.
    let (kind, word) = unsafe { concrete(WordKind::OBJECT, value as usize) };
    if kind.raw() == 10 { word } else { 0 }
}

/// Test the original allocation's type without assuming a tuple element layout.
///
/// # Safety
/// The caller roots the erased value and its payload for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_is_exact_tuple(value: *const Object) -> bool {
    // SAFETY: a rooted kind-6 word owns its record and immutable generated metadata.
    unsafe {
        object(value)
            .0
            .with(super::exceptions::projected_word)
            .is_some_and(|(kind, word)| {
                kind.raw() == 6 && records::imre_record_is_exact_tuple(word as *const Word)
            })
    }
}

/// Borrow the exact string word while its projected owner remains rooted.
pub(super) fn exact_text_word(storage: &Storage) -> Option<Word> {
    let (kind, word) = super::exceptions::projected_word(storage)?;
    (kind == WordKind::STR && word != 0).then_some(word)
}

/// Acquire the original exact string from an erased object, SystemExit code, or module member.
///
/// # Safety
/// The caller roots the native object for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_exact_text(value: *const Object) -> *const Str {
    // SAFETY: the caller roots both the view and its projected word.
    if let Some(word) = unsafe { object(value).0.with(exact_text_word) } {
        // SAFETY: the boxed owner keeps the exact string alive during acquisition.
        return StrOwner::into_raw(unsafe { StrOwner::acquire_word(word) });
    }
    Error::return_static_message(
        super::exceptions::Kind::TypeError,
        "expected an exact str",
        std::ptr::null(),
    )
}

/// Acquire a text or buffer payload as a tagged owner. The mask uses the low
/// three-bit union tags. A bytearray must keep its allocation across mutation.
///
/// # Safety
/// The caller roots the erased view and its payload throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_buffer(value: *const Object, mask: u32) -> usize {
    // SAFETY: the view owns the word, including the nested Object for kind 5.
    if let Some((kind, word)) = unsafe { object(value).0.with(super::exceptions::projected_word) }
        && word != 0
    {
        let tag = match kind.raw() {
            3 => Some(0),
            8 => Some(1),
            // SAFETY: only a rooted Object can have kind 5.
            5 if unsafe {
                object(word as *const Object)
                    .0
                    .with(|s| matches!(s, Storage::ByteArray(_)))
            } =>
            {
                Some(2)
            }
            _ => None,
        };
        if let Some(tag) = tag
            && mask & (1 << tag) != 0
        {
            // SAFETY: the payload is still rooted and its allocation has three
            // spare low bits as required by unions::member.
            return unsafe { kind.acquire(word) }.into_word() | tag;
        }
    }
    Error::return_static_message(
        super::exceptions::Kind::TypeError,
        "unexpected text or buffer type",
        0,
    )
}

/// Borrow the original memory stream for a concrete class check or checked projection.
///
/// # Safety
/// The caller roots a file or an erased object view throughout the borrow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_memory_stream_payload(
    value: *const Object,
    boxed: bool,
    text: bool,
) -> *const Object {
    // SAFETY: the erased owner, when present, retains the nested native object.
    unsafe {
        let payload = if boxed {
            let Some((kind, word)) = object(value).0.with(super::exceptions::projected_word) else {
                return std::ptr::null();
            };
            if kind.raw() != 5 {
                return std::ptr::null();
            }
            word as *const Object
        } else {
            value
        };
        object(payload).0.with(|storage| match storage {
            Storage::File(file)
                if file
                    .memory_class()
                    .is_some_and(|(_, kind)| kind == if text { 20 } else { 19 }) =>
            {
                payload
            }
            _ => std::ptr::null(),
        })
    }
}

/// Borrow the payload of an erased instance with the requested exact class.
///
/// # Safety
/// The caller roots the erased value for the lifetime of the returned borrow.
/// The requested descriptor is immutable compiler-emitted class metadata.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_object_record_payload(
    value: *const Object,
    expected: *const records::RecordDescriptor,
) -> *const Word {
    // SAFETY: the rooted object keeps the candidate payload alive.
    unsafe {
        (*value).0.with(|s| {
            if let Storage::ObjectValue(v) = s
                && v.kind.raw() == 6
            {
                let ptr = v.word as *const Word;
                if records::descriptor(ptr).same_class(&*expected) {
                    return ptr;
                }
            }
            std::ptr::null()
        })
    }
}

pub(super) fn length(kind: WordKind, word: Word) -> Result<Option<usize>, Error> {
    // SAFETY: each admitted exact type is read through its own representation.
    unsafe {
        Ok(match kind.raw() {
            3 => Some((&*(word as *const Str)).chars().count()),
            4 => Some(
                (&*(word as *const crate::List))
                    .0
                    .with(crate::IntWords::len),
            ),
            5 => {
                return object(word as *const Object).0.with(|s| match s {
                    Storage::Sequence(v) => v.resolved().map(|v| Some(v.values.len())),
                    _ => Ok(None),
                });
            }
            6 => {
                let layout = records::descriptor(word as *const Word);
                layout.class_semantics().is_none().then(|| layout.len())
            }
            8 => Some((&*(word as *const Bytes)).len()),
            10 => super::string_enums::string_value(word).map(|s| s.chars().count()),
            _ => None,
        })
    }
}

/// Observable Python length, including containers whose members are not sequence indices.
pub(super) fn python_length(kind: WordKind, word: Word) -> Result<Option<usize>, Error> {
    Ok(length(kind, word)?.or_else(|| {
        if kind.raw() != 5 {
            return None;
        }
        // SAFETY: this rooted object stays live for the brief storage read.
        unsafe {
            object(word as *const Object)
                .0
                .with(|storage| match storage {
                    Storage::ByteArray(bytes) => Some(bytes.len()),
                    _ => storage.mapping_or_set_len(),
                })
        }
    }))
}

/// # Safety
/// The caller roots a sequence and has checked the element index against its length.
pub(super) unsafe fn sequence_item(
    kind: WordKind,
    word: Word,
    i: usize,
) -> Result<(WordKind, Word), Error> {
    // SAFETY: each concrete representation retains its element during the read.
    unsafe {
        Ok(match kind.raw() {
            4 => (&*(word as *const crate::List))
                .0
                .with(|v| (WordKind::new(2), v[i].0)),
            5 => {
                return object(word as *const Object).0.with(|s| {
                    let Storage::Sequence(v) = s else {
                        unreachable!("admitted typed list")
                    };
                    let v = v.resolved()?;
                    Ok(concrete(v.kind, v.values[i]))
                });
            }
            6 => tuple_item(word, i),
            _ => unreachable!("list or tuple"),
        })
    }
}

/// Compare nested native sequences independent of their storage specialization.
pub(super) unsafe fn equal(left: (WordKind, Word), right: (WordKind, Word)) -> bool {
    // SAFETY: the arguments stay rooted for the comparison.
    crate::finish(unsafe { try_equal(left, right) }, false)
}

pub(super) unsafe fn try_equal(
    left: (WordKind, Word),
    right: (WordKind, Word),
) -> Result<bool, Error> {
    let numeric = |(k, w): (WordKind, Word)| {
        if k.raw() == 1 {
            (WordKind::new(2), (w << 1) | 1)
        } else {
            (k, w)
        }
    };
    // Only unvisited siblings occupy the worklist. A wide tuple costs no
    // auxiliary space, and ordinary scalar comparisons do not allocate.
    type Field = (WordKind, Word);
    let mut pending = smallvec::SmallVec::<[(Field, Field, usize, usize); 4]>::new();
    let mut next = (left, right);
    loop {
        // SAFETY: both current fields stay rooted by the original comparison operands.
        let ((ka, wa), (kb, wb)) = unsafe {
            (
                numeric(concrete(next.0.0, next.0.1)),
                numeric(concrete(next.1.0, next.1.1)),
            )
        };
        let sequence = |kind: WordKind, word| -> Result<_, Error> {
            Ok(match kind.raw() {
                4 => 1,
                5 if length(kind, word)?.is_some() => 1,
                6 if length(kind, word)?.is_some() => 2,
                _ => 0,
            })
        };
        let (a, b) = ((ka, wa), (kb, wb));
        let left_sequence = sequence(ka, wa)?;
        if left_sequence != 0 && left_sequence == sequence(kb, wb)? {
            // SAFETY: both words are rooted exact sequences, read within checked bounds.
            unsafe {
                let n = length(ka, wa)?.unwrap();
                if Some(n) != length(kb, wb)? {
                    return Ok(false);
                }
                if !(ka == kb && wa == wb) && n != 0 {
                    if n > 1 {
                        if pending.try_reserve(1).is_err() {
                            return Err(Error::memory_error());
                        }
                        pending.push((a, b, 1, n));
                    }
                    next = (sequence_item(ka, wa, 0)?, sequence_item(kb, wb, 0)?);
                    continue;
                }
            }
        } else if matches!((ka.raw(), kb.raw()), (5, 8) | (8, 5)) {
            let (buffer, bytes) = if ka.raw() == 5 { (wa, wb) } else { (wb, wa) };
            // SAFETY: both inputs remain rooted during the read. Lists
            // and tuples are distinct from either kind of byte buffer.
            if !unsafe {
                object(buffer as *const Object).0.with(|s| {
                    matches!(s, Storage::ByteArray(data)
                        if data.as_slice() == (&*(bytes as *const Bytes)).as_slice())
                })
            } {
                return Ok(false);
            }
        } else if matches!((ka.raw(), kb.raw()), (3, 10) | (10, 3)) {
            let (text, tag) = if ka.raw() == 3 { (wa, wb) } else { (wb, wa) };
            // SAFETY: the input owns the string while we compare the StrEnum's value.
            let text = unsafe { &*(text as *const Str) };
            if !super::string_enums::string_value(tag).is_some_and(|s| *s == *text) {
                return Ok(false);
            }
        } else if ka.raw() == 10 && kb.raw() == 10 && wa != wb {
            let (Some(a), Some(b)) = (
                super::string_enums::string_value(wa),
                super::string_enums::string_value(wb),
            ) else {
                return Ok(false);
            };
            if a != b {
                return Ok(false);
            }
        } else if ka != kb {
            let (integer, float) = match (ka.raw(), kb.raw()) {
                (2, 7) => (wa, wb),
                (7, 2) => (wb, wa),
                _ => return Ok(false),
            };
            // SAFETY: the exact int stays rooted throughout the lossless comparison.
            let integer = unsafe { Int::borrow(integer) };
            if crate::floats::compare(&integer, f64::from_bits(float as u64)) != 0 {
                return Ok(false);
            }
        } else {
            // SAFETY: a matching concrete scalar or identical rooted tuple.
            if !unsafe { values::try_equal(wa, wb, ka) }? {
                return Ok(false);
            }
        }
        let Some((a, b, i, n)) = pending.pop() else {
            return Ok(true);
        };
        if i + 1 < n {
            pending.push((a, b, i + 1, n));
        }
        // SAFETY: the outer exception or comparison operand roots every tuple.
        next = unsafe { (sequence_item(a.0, a.1, i)?, sequence_item(b.0, b.1, i)?) };
    }
}

#[cfg(test)]
mod class_tests {
    use super::*;
    use crate::ObjectOwner;

    #[test]
    fn ordered_numbers_keep_integer_precision_and_nan_is_unordered() {
        let integer = Int::small(9_007_199_254_740_993).unwrap().into_raw();
        let adjacent = 9_007_199_254_740_992.0_f64.to_bits() as usize;
        let nan = f64::NAN.to_bits() as usize;
        // SAFETY: the integer is immediate. The two live object owners
        // keep the borrowed views rooted across each non-consuming call.
        unsafe {
            let big = ObjectOwner::from_raw(imre_box_value(2, integer));
            let qnan = ObjectOwner::from_raw(imre_box_value(7, nan));
            let (n, q) = (ObjectOwner::as_ptr(&big), ObjectOwner::as_ptr(&qnan));
            assert_eq!(imre_object_number_order(n, 7, adjacent, 2, 0), 1);
            assert_eq!(imre_object_number_order(n, 7, adjacent, 0, 1), 1);
            assert_eq!(imre_object_number_order(n, 7, adjacent, 1, 0), 0);
            for op in 0..4 {
                for reverse in 0..2 {
                    assert_eq!(imre_object_number_order(n, 7, nan, op, reverse), 0);
                    assert_eq!(imre_object_number_order(q, 2, integer, op, reverse), 0);
                    assert_eq!(imre_object_number_order(q, 7, nan, op, reverse), 0);
                }
            }
            assert_eq!(ObjectOwner::strong_count(&big), 1);
            assert_eq!(ObjectOwner::strong_count(&qnan), 1);
        }
    }

    #[test]
    fn erased_enum_class_acquires_the_qualified_root_for_its_tag() {
        let other = StrOwner::new(Str::new("other.Status"));
        let expected = StrOwner::new(Str::new("package.Status"));
        let roots = [StrOwner::as_ptr(&other), StrOwner::as_ptr(&expected)];
        let names = roots.each_ref().map(std::ptr::from_ref);
        // SAFETY: tag two is an immediate member. Take ownership of the box.
        let value = unsafe { ObjectOwner::from_raw(imre_box_value(10, 2)) };
        // SAFETY: the entries point to live string roots and value holds the
        // boxed member. Take the owned class and clear the temporary table
        // before either root drops.
        let class = unsafe {
            super::super::string_enums::imre_enum_class_table(names.as_ptr(), names.len());
            let class = StrOwner::from_raw(imre_object_class(ObjectOwner::as_ptr(&value)));
            super::super::string_enums::imre_enum_class_table(std::ptr::null(), 0);
            class
        };
        drop(value);
        assert!(StrOwner::ptr_eq(&class, &expected));
        assert_eq!(StrOwner::strong_count(&expected), 2);
        assert_eq!(StrOwner::strong_count(&other), 1);
        drop(class);
        assert_eq!(StrOwner::strong_count(&expected), 1);
    }
}
