//! Slice bounds follow Python's search rules. Unlike a slice, a start
//! past the end cannot match even an empty needle. The same is true of
//! inverted bounds, which need to survive normalization as a failed search.
use super::{Error, Int, Kind, ManuallyDrop, Str, StrOwner, Word, search_offset};
use crate::{Bytes, string_cursor};
use imre_ast::strings::Search;
use memchr::memmem;
use std::ops::Range;

/// # Safety
/// Nonzero bounds are rooted Python integers.
unsafe fn bounds(start: Word, end: Word, len: usize) -> Option<Range<usize>> {
    // SAFETY: the caller roots both optional integers through normalization.
    let (start, end) = unsafe {
        (
            (start != 0).then(|| Int::borrow(start)),
            (end != 0).then(|| Int::borrow(end)),
        )
    };
    let first = search_offset(start.as_deref(), || len)?;
    let last = end
        .as_deref()
        .and_then(|n| search_offset(Some(n), || len))
        .unwrap_or(len)
        .min(len);
    (first <= last).then_some(first..last)
}

/// Match bytes in a validated region. UTF-8 matches of a nonempty string
/// begin on code point boundaries. Count empty matches in source units.
fn search(op: Search, region: Option<(usize, &[u8])>, needle: &[u8], text: bool) -> Word {
    let units = |prefix: &[u8]| {
        if text {
            // Count UTF-8 leading bytes. A continuation never starts a match.
            prefix.iter().filter(|&&byte| byte & 0xc0 != 0x80).count()
        } else {
            prefix.len()
        }
    };
    if op.is_affix() {
        return Word::from(region.is_some_and(|(_, data)| {
            if op == Search::StartsWith {
                data.starts_with(needle)
            } else {
                data.ends_with(needle)
            }
        }));
    }
    if op == Search::Count {
        let count = region.map_or(0, |(_, data)| {
            if needle.is_empty() {
                units(data) + 1
            } else {
                memmem::find_iter(data, needle).count()
            }
        });
        return Int::from_usize(count).into_raw();
    }
    let position = region.and_then(|(first, data)| {
        let at = if matches!(op, Search::RFind | Search::RIndex) {
            memmem::rfind(data, needle)
        } else {
            memmem::find(data, needle)
        }?;
        Some(first + units(&data[..at]))
    });
    if let Some(at) = position {
        Int::from_usize(at).into_raw()
    } else if matches!(op, Search::Index | Search::RIndex) {
        let message = if text {
            "substring not found"
        } else {
            "subsection not found"
        };
        Error::new(Kind::ValueError, message).returning(0)
    } else {
        Int::small(-1).unwrap().into_raw()
    }
}

/// # Safety
/// The strings and any nonzero integer bounds are rooted through the call.
/// Affix predicates return raw booleans. Other results are owned integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_search(
    op: Search,
    source: *const Str,
    needle: *const Str,
    start: Word,
    end: Word,
) -> Word {
    // SAFETY: both strings stay rooted. The cursor only borrows the owner.
    let (source, needle) = unsafe { (ManuallyDrop::new(StrOwner::from_raw(source)), &*needle) };
    let len = string_cursor::length(&source);
    // SAFETY: both optional integer arguments remain rooted.
    let selected = unsafe { bounds(start, end, len) }.map(|r| {
        let text = string_cursor::region(&source, r.start as isize, r.end as isize);
        (r.start, text.as_bytes())
    });
    search(op, selected, needle.as_bytes(), true)
}

/// # Safety
/// All byte strings and any nonzero bounds stay rooted through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_search(
    op: Search,
    source: *const Bytes,
    needle: *const Bytes,
    start: Word,
    end: Word,
) -> Word {
    // SAFETY: both handles and bounds are rooted and immutable.
    let (source, needle) = unsafe { (&*source, &*needle) };
    // SAFETY: the caller roots both optional integer arguments.
    let selected = unsafe { bounds(start, end, source.len()) }.map(|r| (r.start, &source[r]));
    search(op, selected, needle, false)
}

/// # Safety
/// The byte string, integer needle and any nonzero bounds are rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_search_int(
    op: Search,
    source: *const Bytes,
    needle: Word,
    start: Word,
    end: Word,
) -> Word {
    // SAFETY: the caller keeps the source and canonical integer rooted.
    let (source, needle) = unsafe { (&*source, Int::borrow(needle)) };
    let Some(byte) = needle.as_small().and_then(|v| u8::try_from(v).ok()) else {
        return Error::new(Kind::ValueError, "byte must be in range(0, 256)").returning(0);
    };
    // SAFETY: the caller roots both optional integer arguments.
    let selected = unsafe { bounds(start, end, source.len()) }.map(|r| (r.start, &source[r]));
    search(op, selected, &[byte], false)
}
