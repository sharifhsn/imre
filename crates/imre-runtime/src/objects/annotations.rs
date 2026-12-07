//! ForwardRef's immutable fields use the normal owned record layout. Nominal
//! equality omits is_argument, as required by annotationlib's compatibility API.
use crate::Word;
use std::fmt::Write as _;

use super::records::descriptor;
use super::words::{NULLABLE, WordKind};
use super::{Str, exceptions, values};

/// # Safety
/// The immutable annotation box contains exactly one initialized member.
pub(super) unsafe fn member(word: Word) -> (WordKind, Word) {
    // SAFETY: the member is at offset zero regardless of its representation.
    unsafe { field(word as *const Word, 0) }
}

/// # Safety
/// Generated code roots the immutable annotation box.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_annotation_kind(word: *const Word) -> u32 {
    // SAFETY: the member descriptor lives as long as the boxed value.
    unsafe { member(crate::to_word(word as usize)).0.raw() }
}

/// # Safety
/// Both pointers borrow immutable annotation boxes of the closed representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_annotation_equal(left: *const Word, right: *const Word) -> u32 {
    // SAFETY: the generic equality traversal reads only the retained exact members.
    u32::from(unsafe {
        values::equal(
            crate::to_word(left as usize),
            crate::to_word(right as usize),
            WordKind::new(13),
        )
    })
}

/// # Safety
/// Both arguments borrow live annotation boxes through this comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_annotation_is(left: *const Word, right: *const Word) -> u32 {
    // SAFETY: the public identity is that of the two boxed members.
    unsafe {
        let (ka, a) = member(crate::to_word(left as usize));
        let (kb, b) = member(crate::to_word(right as usize));
        u32::from(ka == kb && (a == b || (ka.raw() == 11 && values::equal(a, b, ka))))
    }
}

/// # Safety
/// The arguments root the annotation and attribute name. The returned ForwardRef is owned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_annotation_ref(word: *const Word, name: *const Str) -> *const Word {
    // SAFETY: the immutable member descriptor identifies its exact layout.
    unsafe {
        let (kind, field) = member(crate::to_word(word as usize));
        if kind.raw() == 12 {
            super::records::imre_record_retain(field as *const Word);
            return field as *const Word;
        }
        let what = match kind.raw() {
            0 => "'NoneType' object".to_owned(),
            3 => "'str' object".to_owned(),
            11 => format!("type object '{}'", *(field as *const Str)),
            _ => unreachable!("unsupported annotation member"),
        };
        exceptions::Error::new(
            exceptions::Kind::AttributeError,
            format!("{what} has no attribute '{}'", *name),
        )
        .raise();
        std::ptr::null()
    }
}

/// Read the exact field kind from the descriptor, including the native owner type.
unsafe fn field(record: *const Word, index: usize) -> (WordKind, Word) {
    // SAFETY: the internal constructor emits five initialized fields in signature order.
    unsafe {
        let kind = WordKind::new(*descriptor(record).kinds.add(index));
        (kind, kind.read_record_field(record.add(index)))
    }
}

/// # Safety
/// Both words root ForwardRef records with live immutable metadata.
pub(super) unsafe fn equal(left: Word, right: Word) -> bool {
    if left == right {
        return true;
    }
    // SAFETY: reads and recursive comparisons borrow fields from both rooted records.
    unsafe {
        [0, 1, 2, 4].into_iter().all(|i| {
            let (kind, a) = field(left as *const Word, i);
            let (other, b) = field(right as *const Word, i);
            kind == other && values::equal(a, b, kind)
        })
    }
}

/// # Safety
/// The word roots a ForwardRef; its owner has a compiler-checked printable layout.
pub(super) unsafe fn write_repr(
    output: &mut values::ReprWriter<'_>,
    word: Word,
) -> std::fmt::Result {
    let record = word as *const Word;
    // SAFETY: all fields stay rooted during formatting, including the optional module and owner.
    unsafe {
        output.write_str("ForwardRef(")?;
        exceptions::write_quoted_repr(&*(field(record, 0).1 as *const Str), output)?;
        let (kind, module) = field(record, 1);
        if module != 0 {
            output.write_str(", module=")?;
            values::try_write_repr(output, module, kind)?;
        }
        if field(record, 4).1 != 0 {
            output.write_str(", is_class=True")?;
        }
        let (kind, owner) = field(record, 2);
        if kind.raw() != 0 && (kind.raw() & NULLABLE == 0 || owner != 0) {
            output.write_str(", owner=")?;
            values::try_write_repr(output, owner, kind)?;
        }
        output.write_char(')')
    }
}

/// # Safety
/// Generated code roots both native references through this comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_forward_ref_equal(left: *const Word, right: *const Word) -> u32 {
    // SAFETY: the generated signature supplies both ForwardRef records.
    u32::from(unsafe {
        equal(
            crate::to_word(left as usize),
            crate::to_word(right as usize),
        )
    })
}
