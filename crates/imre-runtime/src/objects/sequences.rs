//! Checked Unicode sequence access and shallow slices of concrete list storage.
use crate::Word;

mod assignment;
mod joins;
pub(super) mod rows;

use crate::{StrOwner, string_cursor};
use num_traits::{Signed, ToPrimitive};

use super::exceptions::{Error, Kind, Result, finish};
use super::text::owned_string;
use super::words::{OwnedWord, WordKind, Words};
use super::{Int, List, Object, Storage, StorageCell, Str, fail, object};

/// Returns a native bound large enough to preserve every possible sequence
/// position. Unlike indexing, slicing clamps arbitrary-precision integers.
///
/// # Safety
/// Zero denotes an omitted/None component; every other word is a rooted Int.
#[inline]
unsafe fn slice_component(word: Word) -> Option<isize> {
    #[cold]
    fn large_bound(value: &Int) -> isize {
        let value = value.big();
        value.to_isize().unwrap_or_else(|| {
            if value.is_negative() {
                isize::MIN
            } else {
                isize::MAX
            }
        })
    }

    if word == 0 {
        return None;
    }
    // SAFETY: nonzero components borrow canonical integer handles.
    let value = unsafe { Int::borrow(word) };
    Some(match value.as_small() {
        Some(n) => isize::try_from(n).unwrap_or(if n < 0 { isize::MIN } else { isize::MAX }),
        None => large_bound(&value),
    })
}

/// A finite cursor over valid indices. Keeping a count avoids advancing past
/// the final item, where an arbitrarily large stride could otherwise overflow.
#[derive(Clone)]
pub(super) struct SliceIndices {
    at: usize,
    stride: usize,
    remaining: usize,
    reverse: bool,
}

impl SliceIndices {
    pub(super) fn contiguous_range(&self) -> Option<std::ops::Range<usize>> {
        (self.remaining == 0 || (!self.reverse && self.stride == 1))
            .then(|| self.at..self.at + self.remaining)
    }

    /// Maps an original slot to its position in this slice without walking skipped slots.
    pub(super) fn position_of(&self, source: usize) -> Option<usize> {
        let delta = if self.reverse {
            self.at.checked_sub(source)?
        } else {
            source.checked_sub(self.at)?
        };
        let pos = delta / self.stride;
        (pos < self.remaining && delta.is_multiple_of(self.stride)).then_some(pos)
    }

    /// Normalizes against the length at the time of access. Omitted negative
    /// stops stay at -1; an explicit -1 first counts backward from the length.
    ///
    /// ```python
    /// values[::-1]    # All elements in reverse.
    /// values[:-1:-1]  # Empty: explicit -1 names the final element.
    /// ```
    ///
    /// # Safety
    /// Components are omitted/None words or rooted canonical Int handles. The
    /// sequence length fits isize, as all runtime-owned allocations require.
    pub(super) unsafe fn new(length: usize, start: Word, stop: Word, step: Word) -> Result<Self> {
        debug_assert!(length <= isize::MAX as usize);
        // SAFETY: all components remain rooted for this normalization.
        let step = unsafe { slice_component(step) }.unwrap_or(1);
        if step == 0 {
            return Err(Error::new(Kind::ValueError, "slice step cannot be zero"));
        }
        // SAFETY: the caller roots both bounds and the zero step was rejected.
        Ok(unsafe { Self::with_step(length, start, stop, step) })
    }

    /// Normalizes rooted optional integer bounds with a known nonzero step.
    unsafe fn with_step(length: usize, start: Word, stop: Word, step: isize) -> Self {
        // SAFETY: both optional integer bounds remain rooted throughout normalization.
        let (first, last) = unsafe { (slice_component(start), slice_component(stop)) };
        Self::from_bounds(length, first, last, step)
    }

    /// Normalizes already decoded bounds against the current sequence length.
    fn from_bounds(length: usize, start: Option<isize>, stop: Option<isize>, step: isize) -> Self {
        let length = length as isize;
        let (low, high) = if step < 0 {
            (-1, length - 1)
        } else {
            (0, length)
        };
        let bound = |v: isize| (if v < 0 { v + length } else { v }).clamp(low, high);
        let start = start
            .map(bound)
            .unwrap_or(if step < 0 { high } else { low });
        let stop = stop.map(bound).unwrap_or(if step < 0 { low } else { high });
        let distance = if step < 0 { start - stop } else { stop - start };
        let remaining = (distance.max(0) as usize).div_ceil(step.unsigned_abs());
        Self {
            // Even an empty unit-step slice has a meaningful insertion point.
            at: if remaining == 0 && step != 1 {
                0
            } else {
                start as usize
            },
            stride: step.unsigned_abs(),
            remaining,
            reverse: step < 0,
        }
    }
}

impl Iterator for SliceIndices {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let at = self.at;
        self.remaining -= 1;
        if self.remaining != 0 {
            self.at = if self.reverse {
                at - self.stride
            } else {
                at + self.stride
            };
        }
        Some(at)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for SliceIndices {}

/// # Safety
/// Both bounds must be omitted (zero) or rooted canonical integers.
pub(super) unsafe fn contiguous_slice<T>(data: &[T], start: Word, stop: Word) -> &[T] {
    if start == 0 && stop == 0 {
        return data;
    }
    // SAFETY: both bounds remain rooted and the unit step is nonzero.
    let indices = unsafe { SliceIndices::with_step(data.len(), start, stop, 1) };
    &data[indices.at..][..indices.len()]
}

/// Returns an independently owned one-code-point string.
///
/// # Safety
/// `value` points to a live native string owner. It and the canonical integer
/// index remain rooted for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_get(value: *const Str, at: Word) -> *const Str {
    // SAFETY: the caller roots the integer throughout conversion.
    let at = unsafe { Int::borrow(at) };
    // SAFETY: the string is immutable and rooted throughout the read.
    let owner = std::mem::ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    let character = match string_character(&owner, &at) {
        Ok(character) => character,
        Err(error) => return error.returning(std::ptr::null()),
    };
    StrOwner::into_raw(owned_string(character.encode_utf8(&mut [0; 4])))
}

/// Return a tagged ordinal for ord(value[at]), or raw zero with a pending error.
/// Even U+0000 has a nonzero tagged representation.
///
/// # Safety
/// The caller roots a native string owner and a canonical integer index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_get_codepoint(value: *const Str, at: Word) -> Word {
    // SAFETY: the caller roots the immutable string. No count is consumed.
    let owner = std::mem::ManuallyDrop::new(unsafe { StrOwner::from_raw(value) });
    // SAFETY: the caller roots the canonical integer throughout conversion.
    let at = unsafe { Int::borrow(at) };
    // Most scans compare each character to a delimiter. Once len() has
    // established ASCII, a positive index is already a byte offset.
    if let Some(index) = at.as_small()
        && let Ok(index) = usize::try_from(index)
        && let Some(&byte) = owner.as_bytes().get(index)
        && (owner.known_ascii() || (index == 0 && byte.is_ascii()))
    {
        return Int::from_usize(usize::from(byte)).into_raw();
    }
    match string_character(&owner, &at) {
        Ok(ch) => Int::from_usize(ch as usize).into_raw(),
        Err(error) => error.returning(0),
    }
}

/// Share Unicode indexing and exact failure messages across owned characters,
/// caller-buffer fragments and ordinal reads.
pub(super) fn string_character(value: &StrOwner, at: &Int) -> Result<char> {
    let at = crate::decode_index(at).map_err(|_| {
        Error::new(
            Kind::IndexError,
            "cannot fit 'int' into an index-sized integer",
        )
    })?;
    crate::string_cursor::character(value, at)
        .ok_or_else(|| Error::new(Kind::IndexError, "string index out of range"))
}

/// Start at the first selected code point, even for reverse slices. Walk dense
/// selections sequentially. Seek to sparse selections instead of repeatedly
/// decoding the gaps between a few distant characters.
fn stepped_slice(text: &StrOwner, slice: SliceIndices) -> Str {
    if slice.len() == 0 {
        return Str::new("");
    }
    let capacity = text.len().min(slice.len().saturating_mul(4));
    let mut result = Str::try_with_capacity(capacity)
        .unwrap_or_else(|_| fail("MemoryError", "string allocation failed"));
    string_cursor::with_cursor(text, |cursor| {
        if slice.stride > string_cursor::BLOCK {
            for i in slice {
                let byte = cursor.boundary(text, i);
                result.push(text[byte..].chars().next().expect("normalized slice index"));
            }
        } else if slice.reverse {
            let end = cursor.boundary(text, slice.at + 1);
            result.extend(
                text[..end]
                    .chars()
                    .rev()
                    .step_by(slice.stride)
                    .take(slice.len()),
            );
        } else {
            let start = cursor.boundary(text, slice.at);
            result.extend(
                text[start..]
                    .chars()
                    .step_by(slice.stride)
                    .take(slice.len()),
            );
        }
    });
    result
}

/// Slices by Unicode code points, preserving combining marks and embedded NULs
/// without grapheme grouping or normalization.
///
/// # Safety
/// The native string owner and nonzero component words remain rooted. Zero denotes
/// omitted or None; other components are canonical Int handles. Returns one owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_slice(
    value: *const Str,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Str {
    // SAFETY: the caller roots the string owner and all supplied integer bounds.
    let (text, first, last, step) = unsafe {
        (
            std::mem::ManuallyDrop::new(StrOwner::from_raw(value)),
            slice_component(start),
            slice_component(stop),
            slice_component(step).unwrap_or(1),
        )
    };
    let result = match step {
        0 => {
            return Error::new(Kind::ValueError, "slice step cannot be zero")
                .returning(std::ptr::null());
        }
        1 => {
            let region =
                string_cursor::region(&text, first.unwrap_or(0), last.unwrap_or(isize::MAX));
            if region.len() == text.len() {
                return StrOwner::into_raw(StrOwner::clone(&text));
            }
            Str::new(region)
        }
        _ => {
            let indices =
                SliceIndices::from_bounds(string_cursor::length(&text), first, last, step);
            stepped_slice(&text, indices)
        }
    };
    StrOwner::into_raw(StrOwner::new(result))
}

/// Compares contiguous slices without constructing either Python string.
///
/// # Safety
/// Both native string owners and all four optional integer bounds must stay rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_slice_equal(
    left: *const Str,
    left_start: Word,
    left_stop: Word,
    right: *const Str,
    right_start: Word,
    right_stop: Word,
) -> u32 {
    unsafe fn region(text: &StrOwner, start: Word, stop: Word) -> &str {
        // In comparisons like text[:n] == prefix, borrow the whole second operand.
        if start == 0 && stop == 0 {
            return text;
        }
        // SAFETY: the caller roots both bounds.
        let (first, last) = unsafe { (slice_component(start), slice_component(stop)) };
        string_cursor::region(text, first.unwrap_or(0), last.unwrap_or(isize::MAX))
    }

    // SAFETY: the caller roots both string owners and all supplied integer bounds.
    // Each region borrows its string, never the cache (the two owners can alias).
    unsafe {
        let left = std::mem::ManuallyDrop::new(StrOwner::from_raw(left));
        let right = std::mem::ManuallyDrop::new(StrOwner::from_raw(right));
        let a = region(&left, left_start, left_stop);
        let b = region(&right, right_start, right_stop);
        u32::from(a == b)
    }
}

/// A null source contributes the single rooted word in `first`. Otherwise
/// first and stop are optional integer bounds on a contiguous source slice.
#[repr(C)]
pub struct ListPart {
    source: *const (),
    first: Word,
    stop: Word,
}

type Spans = smallvec::SmallVec<[std::ops::Range<usize>; 4]>;

/// Parts have no stride. Clamp both ends exactly as for a positive slice,
/// without forming a general (possibly reversed) slice iterator.
///
/// # Safety
/// Each nonzero component is a rooted integer. The storage length fits isize.
#[inline]
unsafe fn contiguous(length: usize, start: Word, stop: Word) -> std::ops::Range<usize> {
    if start == 0 && stop == 0 {
        return 0..length;
    }
    let bound = |component: isize| {
        if component < 0 {
            length.saturating_sub(component.unsigned_abs())
        } else {
            length.min(component as usize)
        }
    };
    // SAFETY: both components remain live throughout normalization.
    let (first, last) = unsafe { (slice_component(start), slice_component(stop)) };
    let first = first.map_or(0, bound);
    first..last.map_or(length, bound).max(first)
}

/// Size the result without materializing a slice or borrowing any storage
/// across a call. The compiler has already evaluated and rooted all parts.
///
/// # Safety
/// Every range has optional Int bounds, rooted until copying has finished.
unsafe fn spans(
    parts: &[ListPart],
    length: impl Fn(*const ()) -> Result<usize>,
) -> Result<(Spans, usize)> {
    let mut spans = Spans::new();
    spans
        .try_reserve_exact(parts.len())
        .map_err(|_| Error::allocation())?;
    let mut total = 0;
    // Even a join of empty inputs or only singleton elements is a safe
    // point. Keep long copy loops responsive with the block checks below.
    super::stdlib::check_interrupt()?;
    for part in parts {
        let span = if part.source.is_null() {
            0..1
        } else {
            let size = length(part.source)?;
            // SAFETY: the caller supplies canonical optional bounds. The
            // omitted step always selects a forward contiguous interval.
            unsafe { contiguous(size, part.first, part.stop) }
        };
        if span.len() > crate::MAX_LIST_LEN - total {
            return Err(Error::memory_error());
        }
        total += span.len();
        spans.push(span);
    }
    Ok((spans, total))
}

/// # Safety
/// `parts` describes `count` live ListPart records. Each contributes a rooted
/// Int, or a rooted integer list with optional Int bounds. Lists can alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_parts(parts: *const ListPart, count: usize) -> *const List {
    // SAFETY: sources and bounds outlive both passes. Allocation, interrupt
    // checks and cloning Int owners cannot reenter a borrowed source.
    let join = || unsafe {
        let parts = std::slice::from_raw_parts(parts, count);
        if let Some(result) = joins::prepend_int(parts) {
            return result;
        }
        let list = |ptr: *const ()| &*ptr.cast::<List>();
        let (spans, total) = spans(parts, |ptr| Ok(list(ptr).0.with(|v| v.len())))?;
        let buffer = if total > crate::INLINE_INTS {
            crate::take_list_buffer(total)
        } else {
            Vec::new()
        };
        let mut owner = crate::try_new_list(buffer).map_err(|_| Error::memory_error())?;
        let target = crate::ListOwner::get_mut(&mut owner).expect("new list is private");
        let values = target.0.words.0.get_mut();
        values
            .try_reserve_exact(total)
            .map_err(|_| Error::allocation())?;
        for (part, span) in parts.iter().zip(spans) {
            if part.source.is_null() {
                values.push((*Int::borrow(part.first)).clone());
            } else {
                list(part.source).0.with(|source| -> Result<()> {
                    for block in source[span].chunks(4096) {
                        if total > 4096 {
                            super::stdlib::check_interrupt()?;
                        }
                        values.extend(block.iter().cloned());
                    }
                    Ok(())
                })?;
            }
        }
        Ok(crate::ListOwner::into_raw(owner))
    };
    finish(join(), std::ptr::null())
}

/// # Safety
/// `parts` describes `count` live ListPart records of the given concrete
/// word kind. List operands are rooted, materialized, non-packed sequences
/// with optional Int bounds. Singleton operands are rooted element words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_parts(
    parts: *const ListPart,
    count: usize,
    kind: u32,
) -> *const Object {
    // SAFETY: both passes run without mutation, callbacks or unrooting.
    // Each copy borrows one source at a time, including for repeated lists.
    let join = || unsafe {
        let parts = std::slice::from_raw_parts(parts, count);
        if kind == 4
            && let Some(result) = joins::insert_row(parts)
        {
            return result;
        }
        let (spans, total) = spans(parts, |ptr| {
            object(ptr.cast()).0.with(|storage| {
                let source = storage.sequence()?;
                source.check_kind(kind);
                Ok(source.values.len())
            })
        })?;
        let mut result = Words::new(kind);
        result
            .values
            .try_reserve_exact(total)
            .map_err(|_| Error::allocation())?;
        for (part, span) in parts.iter().zip(spans) {
            if part.source.is_null() {
                result.extend_rooted(std::slice::from_ref(&part.first));
            } else {
                object(part.source.cast()).0.with(|storage| -> Result<()> {
                    for block in storage.sequence()?.values[span].chunks(4096) {
                        if total > 4096 {
                            super::stdlib::check_interrupt()?;
                        }
                        result.extend_rooted(block);
                    }
                    Ok(())
                })?;
            }
        }
        crate::ObjectOwner::try_new(Object(StorageCell::new(result.into_storage())))
            .map(crate::ObjectOwner::into_raw)
            .map_err(|_| Error::memory_error())
    };
    finish(join(), std::ptr::null())
}

/// Copies integer owners into a distinct list, including for a full slice.
///
/// # Safety
/// Root the source list and every nonzero canonical Int component. Zero denotes
/// an omitted/None component; the returned list owns all selected values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_slice(
    value: *const List,
    start: Word,
    stop: Word,
    step: Word,
) -> *const List {
    // SAFETY: cloning selected Int owners cannot reenter. Only a new owned
    // vector escapes the source storage borrow; pending is installed afterward.
    let result = unsafe {
        (&*value).0.with(|values| {
            let slice = SliceIndices::new(values.len(), start, stop, step)?;
            let mut result = crate::take_list_buffer(slice.len());
            result
                .try_reserve_exact(slice.len())
                .map_err(|_| Error::allocation())?;
            if let Some(range) = slice.contiguous_range() {
                let part = &values[range];
                // An odd integer word carries no owner. Reduce the tags in
                // parallel so a contiguous copy of small values can use one
                // bulk transfer. A single shared or prefix owner requires
                // normal cloning, even if every other value is immediate.
                if part.len() >= 32 && part.iter().fold(1, |tags, v| tags & v.0) != 0 {
                    result.extend(part.iter().map(|v| Int(v.0)));
                } else {
                    result.extend_from_slice(part);
                }
            } else {
                result.extend(slice.map(|at| values[at].clone()));
            }
            Ok(result)
        })
    };
    finish(result.map(crate::new_list), std::ptr::null())
}

/// Reduces the selected integer values without allocating the temporary slice.
///
/// The compiler evaluates this subtotal where the original slice was created,
/// before evaluating and adding `sum`'s start. Later source mutations therefore
/// cannot change the numeric snapshot, and zero-step errors retain their order.
///
/// # Safety
/// Root the source list and every nonzero canonical Int component. Zero denotes
/// an omitted/None component. No source borrow escapes; success returns one
/// owned canonical integer, while failure installs an error and returns tagged zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_slice_sum(
    value: *const List,
    start: Word,
    stop: Word,
    step: Word,
) -> Word {
    // SAFETY: normalization and exact integer addition cannot reenter the
    // rooted list. Only an independently owned subtotal escapes its borrow.
    let subtotal = unsafe {
        (&*value).0.with(|values| {
            let slice = SliceIndices::new(values.len(), start, stop, step)?;
            Ok(sum_integer_slice(values, slice))
        })
    };
    finish(subtotal.map(Int::into_raw), 1)
}

/// # Safety
/// The caller roots the list and the nullable slice components. The
/// result is a raw word. The caller checks errors before using it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_slice_sum_word(
    value: *const List,
    start: Word,
    stop: Word,
    step: Word,
) -> u64 {
    // SAFETY: the same normalization as the unbounded reduction runs
    // before any subsequent start expression can mutate the input list.
    let subtotal = unsafe {
        (&*value).0.with(|values| {
            let slice = SliceIndices::new(values.len(), start, stop, step)?;
            Ok(crate::sum_words(slice.map(|i| &values[i]), 0))
        })
    };
    finish(subtotal, 0)
}

/// Exposes unit and alternating strides as bounded slice iterators, so the
/// checked integer reduction can vectorize without a bounds check per item.
/// Both its speculative pass and arbitrary-precision fallback retain the
/// original selection order, including reverse slices.
fn sum_integer_slice(values: &[Int], slice: SliceIndices) -> Int {
    if slice.len() == 0 {
        return Int::small(0).unwrap();
    }
    if slice.stride > 2 {
        return crate::sum_ints(slice.map(|at| &values[at]));
    }
    // Normalization proves both endpoints are valid and their distance fits
    // the source length. Slicing checks that bound once before iteration.
    let distance = (slice.len() - 1) * slice.stride;
    let (first, last) = if slice.reverse {
        (slice.at - distance, slice.at)
    } else {
        (slice.at, slice.at + distance)
    };
    let values = &values[first..=last];
    if slice.stride == 1 {
        if slice.reverse {
            crate::sum_ints(values.iter().rev())
        } else {
            crate::sum_ints(values.iter())
        }
    } else if slice.reverse {
        let (remainder, pairs) = values.as_rchunks::<2>();
        crate::sum_ints(
            pairs
                .iter()
                .rev()
                .map(|pair| &pair[1])
                .chain(remainder.iter().rev()),
        )
    } else {
        let (pairs, remainder) = values.as_chunks::<2>();
        crate::sum_ints(pairs.iter().map(|pair| &pair[0]).chain(remainder.iter()))
    }
}

/// Preserves the source's concrete element descriptor and acquires shallow
/// copies, so referenced objects retain shared identity after either list drops.
///
/// # Safety
/// Root the source sequence and all nonzero canonical Int component words.
/// Zero denotes omitted/None; the result transfers one independent list owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_slice(
    value: *const Object,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Object {
    // SAFETY: exact-kind acquisition cannot reenter and only independent owners
    // leave storage. A normalization failure is raised after the borrow ends.
    let result = unsafe {
        object(value).0.with(|storage| {
            if let Some(rows) = storage.sequence_storage().rows() {
                return rows.slice(SliceIndices::new(rows.len(), start, stop, step)?);
            }
            let values = storage.sequence()?;
            let slice = SliceIndices::new(values.values.len(), start, stop, step)?;
            let mut result = Words::new(values.kind.raw());
            result
                .values
                .try_reserve_exact(slice.len())
                .map_err(|_| Error::allocation())?;
            for at in slice {
                result
                    .values
                    .push(values.kind.acquire(values.values[at]).into_word());
            }
            Ok(result)
        })
    };
    finish(
        result.and_then(|values| {
            crate::ObjectOwner::try_new(Object(StorageCell::new(values.into_storage())))
                .map(crate::ObjectOwner::into_raw)
                .map_err(|_| Error::memory_error())
        }),
        std::ptr::null(),
    )
}

/// Roots the immutable source and advances a UTF-8 byte boundary once per code
/// point. No character-index lookup or iterator borrow survives a loop body.
pub(super) struct StringIterator {
    owner: StrOwner,
    position: usize,
    reverse: bool,
}

impl StringIterator {
    /// The cursor starts at a UTF-8 boundary and advances by a whole scalar.
    #[inline(always)]
    fn next_character(&mut self) -> Option<char> {
        let text = self.owner.as_str();
        if self.reverse {
            let last = self.position.checked_sub(1)?;
            let byte = text.as_bytes()[last];
            let ch = if byte.is_ascii() {
                char::from(byte)
            } else {
                text[..self.position].chars().next_back()?
            };
            self.position -= ch.len_utf8();
            Some(ch)
        } else {
            let byte = *text.as_bytes().get(self.position)?;
            let ch = if byte.is_ascii() {
                char::from(byte)
            } else {
                text[self.position..].chars().next()?
            };
            self.position += ch.len_utf8();
            Some(ch)
        }
    }

    fn next_string(&mut self) -> Option<StrOwner> {
        let before = self.position;
        self.next_character()?;
        let bytes = before.min(self.position)..before.max(self.position);
        Some(owned_string(&self.owner[bytes]))
    }

    pub(super) fn next(&mut self) -> Option<(OwnedWord, Option<OwnedWord>)> {
        let word = StrOwner::into_raw(self.next_string()?) as Word;
        // SAFETY: the string transfers one owner of the exact string kind.
        let value = unsafe { OwnedWord::from_owned(word, WordKind::new(3)) };
        Some((value, None))
    }
}

/// Returns an owned character string, or zero when the cursor is exhausted.
///
/// # Safety
/// The caller roots an exact native string cursor and adopts every nonzero result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_iter_next_owned(cursor: *const Object) -> Word {
    // SAFETY: the caller roots this exact cursor throughout its nonreentrant pull.
    unsafe {
        string_iter_next(cursor, |iter| {
            Some(StrOwner::into_raw(iter.next_string()?) as Word)
        })
    }
}

/// Returns a tagged Unicode scalar, or zero when the cursor is exhausted.
///
/// # Safety
/// The caller roots an exact native string cursor throughout this nonreentrant pull.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_iter_next_codepoint(cursor: *const Object) -> Word {
    // SAFETY: the caller roots this exact cursor. Even NUL has a nonzero tagged word.
    unsafe {
        string_iter_next(cursor, |iter| {
            Int::small(i64::from(iter.next_character()? as u32)).map(Int::into_raw)
        })
    }
}

/// Borrows the UTF-8 bounds of a rooted string without allocating an iterator.
///
/// # Safety
/// The caller keeps the string alive and immutable through the final read and
/// supplies a writable end pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_bounds(value: *const Str, end: *mut *const u8) -> *const u8 {
    // SAFETY: the rooted source owns the buffer and the caller supplied the output pointer.
    unsafe {
        let bytes = (&*value).as_bytes().as_ptr_range();
        end.write(bytes.end);
        bytes.start
    }
}

// Limit optional scan storage across cursors, recursive calls and threads.
// Relaxed operations account for allocation size only, never publish pointers.
const MAX_SCALARS: usize = 8 * 1024 * 1024 / size_of::<u32>();
static LIVE_SCALARS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Try promoting a complete UTF-8 range to an owned, fixed-width scalar array.
/// On refusal, return null and preserve the original end for streaming.
///
/// # Safety
/// The input range must be rooted, valid UTF-8. A successful result and the
/// replaced end must be passed exactly once to imre_release_scalars.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_decode_scalars(start: *const u8, end: &mut *const u8) -> *const u32 {
    use std::sync::atomic::Ordering::Relaxed;

    // SAFETY: both pointers delimit the same live UTF-8 allocation.
    let bytes = unsafe { end.offset_from_unsigned(start) };
    if !(128..=4 * MAX_SCALARS).contains(&bytes) {
        return std::ptr::null();
    }
    // SAFETY: the cursor starts at the first byte of its immutable source.
    let text = unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(start, bytes)) };
    let len = text.chars().count();
    if len == bytes
        || LIVE_SCALARS
            .try_update(Relaxed, Relaxed, |live| {
                (live + len <= MAX_SCALARS).then_some(live + len)
            })
            .is_err()
    {
        return std::ptr::null();
    }
    let mut values = Vec::new();
    if values.try_reserve_exact(len).is_err() {
        LIVE_SCALARS.fetch_sub(len, Relaxed);
        return std::ptr::null();
    }
    values.extend(text.chars().map(u32::from));
    let first = Box::into_raw(values.into_boxed_slice()).cast::<u32>();
    // SAFETY: this is the one-past pointer for the boxed allocation.
    *end = unsafe { first.add(len).cast() };
    first
}

/// # Safety
/// Supply the live, nonnull bounds returned by imre_decode_scalars once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_release_scalars(first: *mut u32, end: *const u32) {
    // SAFETY: the original bounds reconstruct the allocation and boxed slice.
    unsafe {
        let len = end.offset_from_unsigned(first);
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            first, len,
        )));
        LIVE_SCALARS.fetch_sub(len, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Sum scalar ordinals (needle -1) or count matches in a bounded prefix.
/// The caller performs the last iteration normally, including any failed read.
///
/// # Safety
/// next..end is a rooted UTF-8 range, or a live u32 range for a nonnull
/// decoded buffer. For indexed loops at and stop are canonical integer words
/// from a unit range. Direct iteration supplies no range cursor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_scalar_prefix(
    next: &mut *const u8,
    end: *const u8,
    decoded: *const u32,
    at: Option<&mut Word>,
    stop: Word,
    needle: i32,
) -> Word {
    // Replace only an immediate cursor, keeping both it and its last step
    // within the original stop. One chunk leaves at most 4096 pulls per poll.
    let mut limit = 4095;
    if let Some(&pos) = at.as_deref() {
        if pos & stop & 1 == 0 || pos >= stop || stop > i64::MAX as Word {
            return 1;
        }
        limit = limit.min(crate::usize_of((stop - pos) / 2 - 1));
    }
    if limit == 0 || *next == end {
        return 1;
    }
    let project = |value: u32| {
        if needle < 0 {
            u64::from(value)
        } else {
            u64::from(value == needle as u32)
        }
    };
    // SAFETY: bounds belong to one live allocation of the selected format.
    let bytes = unsafe { end.offset_from_unsigned(*next) };
    let (count, consumed, total) = if decoded.is_null() {
        // SAFETY: every streaming pull stops on a valid UTF-8 boundary.
        let text =
            unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(*next, bytes)) };
        // Bounding bytes also bounds scalars. Leave at least the last scalar
        // for the caller, whose ordinary pull advances even on an empty prefix.
        let consumed = text.floor_char_boundary(limit.min(bytes - 1));
        let mut count = 0;
        let mut total = 0;
        for value in text[..consumed].chars() {
            count += 1;
            total += project(value as u32);
        }
        (count, consumed, total)
    } else {
        let count = limit.min((bytes / size_of::<u32>()).saturating_sub(1));
        // SAFETY: the promoted buffer consists of aligned initialized scalars.
        let values = unsafe { std::slice::from_raw_parts(next.cast::<u32>(), count) };
        (
            count,
            size_of_val(values),
            values.iter().copied().map(project).sum(),
        )
    };
    // SAFETY: both paths consume a prefix and retain at least one scalar
    // whenever the input was nonempty.
    *next = unsafe { next.add(consumed) };
    if let Some(pos) = at {
        *pos += 2 * count as Word;
    }
    // 4095 times the largest scalar fits an immediate integer.
    Int::small(total as i64).unwrap().into_raw()
}

/// Reduce whole periods of an immutable repeated string, independent of
/// cursor phase. One full rotation always has the same byte width, scalar
/// count and sum (or match count). Leave the last scalar for the caller.
///
/// # Safety
/// The cursor must satisfy imre_scalar_prefix's UTF-8 contract. The three
/// period arguments describe the nonempty repeated literal proved by the
/// compiler, in bytes, scalar count and contribution to the reduction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_periodic_scalar_prefix(
    next: &mut *const u8,
    end: *const u8,
    at: Option<&mut Word>,
    stop: Word,
    width: u64,
    length: u64,
    contribution: u64,
    needle: i32,
) -> Word {
    // SAFETY: both UTF-8 pointers belong to the same rooted allocation.
    let remaining = unsafe { end.offset_from_unsigned(*next) };
    let mut cycles = (remaining.saturating_sub(1) as u64) / width;
    if let Some(&position) = at.as_deref() {
        if position & stop & 1 == 0 || position >= stop || stop > i64::MAX as Word {
            return 1;
        }
        cycles = cycles.min(((stop - position) as u64 / 2 - 1) / length);
    }
    if cycles == 0 {
        // The final partial rotation can still span thousands of scalars.
        // SAFETY: a periodic cursor always holds the original UTF-8 bounds.
        return unsafe { imre_scalar_prefix(next, end, std::ptr::null(), at, stop, needle) };
    }
    // A chunk is always a tagged value, even when the full sum needs a BigInt.
    cycles = cycles.min(((1_u64 << 62) - 1) / contribution.max(1));
    // SAFETY: complete rotations consume at most remaining - 1 bytes and
    // the new cursor has the same UTF-8 phase as the old one.
    *next = unsafe { next.add((cycles * width) as usize) };
    if let Some(position) = at {
        *position += (2 * cycles * length) as Word;
    }
    Int::small((cycles * contribution) as i64)
        .unwrap()
        .into_raw()
}

unsafe fn string_iter_next(
    cursor: *const Object,
    pull: impl FnOnce(&mut StringIterator) -> Option<Word>,
) -> Word {
    // SAFETY: the caller roots the cursor; neither pull can reenter its storage.
    unsafe {
        object(cursor).0.with_mut(|storage| {
            let Storage::StringIterator(iter) = storage else {
                unreachable!("exact string iterator")
            };
            pull(iter).unwrap_or(0)
        })
    }
}

/// Creates a linear Unicode-code-point cursor for the shared iterator-next ABI.
/// Each successful step transfers an owned string in key_out; value_out is unused.
///
/// # Safety
/// The source string is rooted. Release the returned Object on every loop exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_iter(value: *const Str) -> *const Object {
    // SAFETY: the rooted source acquires an independent owner for the cursor.
    let owner = unsafe { crate::StrOwner::acquire_word(value as Word) };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::StringIterator(StringIterator {
            owner,
            position: 0,
            reverse: false,
        }),
    ))))
}

/// Creates a reverse Unicode cursor without copying or rescanning the prefix.
///
/// # Safety
/// The source is rooted. Release the returned iterator on every consumer exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_reverse_iter(value: *const Str) -> *const Object {
    // SAFETY: the rooted source acquires an independent owner for this cursor.
    let owner: StrOwner = unsafe { crate::StrOwner::acquire_word(value as Word) };
    let position = owner.len();
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::StringIterator(StringIterator {
            owner,
            position,
            reverse: true,
        }),
    ))))
}

/// Builds the eager integer list without allocating one-character strings.
///
/// ```python
/// list(map(int, "1٢3"))  # [1, 2, 3]
/// ```
///
/// Only Unicode 16 decimal digits are valid single-character integer literals.
/// The first invalid code point installs the ordinary `int` ValueError and
/// returns null; success transfers a fresh list containing immediate integers.
///
/// # Safety
/// The caller roots the immutable string for this call. No borrowed source or
/// private output buffer escapes, and conversion cannot invoke user code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_int_list(value: *const Str) -> *const List {
    // SAFETY: the caller keeps this immutable string rooted throughout conversion.
    let text = unsafe { &*value };
    let list = string_integer_values(text)
        .map_err(|(_, error)| error)
        .and_then(|values| crate::try_new_list(values).map_err(|_| Error::allocation()));
    finish(list.map(crate::ListOwner::into_raw), std::ptr::null())
}

/// Convert an exact string, reporting the consumed UTF-8 bytes on failure.
pub(crate) fn string_integer_values(text: &str) -> std::result::Result<Vec<Int>, (usize, Error)> {
    let ascii = text.is_ascii();
    let length = if ascii {
        text.len()
    } else {
        text.chars().count()
    };
    let mut values = crate::take_list_buffer(length);
    values
        .try_reserve_exact(length)
        .map_err(|_| (0, Error::allocation()))?;
    let slots = &mut values.spare_capacity_mut()[..length];
    if ascii {
        for (chunk, (slots, bytes)) in slots
            .chunks_mut(32)
            .zip(text.as_bytes().chunks(32))
            .enumerate()
        {
            let mut invalid = false;
            for (slot, &byte) in slots.iter_mut().zip(bytes) {
                let digit = byte.wrapping_sub(b'0');
                invalid |= digit > 9;
                slot.write(Int::small(i64::from(digit)).unwrap());
            }
            if invalid {
                let index = chunk * 32 + bytes.iter().position(|b| !b.is_ascii_digit()).unwrap();
                return Err((
                    index + 1,
                    crate::integer_text::invalid_literal(&text[index..index + 1]),
                ));
            }
        }
    } else {
        for (slot, (offset, character)) in slots.iter_mut().zip(text.char_indices()) {
            let end = offset + character.len_utf8();
            let Some(digit) = crate::integer_text::decimal_digit(character) else {
                return Err((
                    end,
                    crate::integer_text::invalid_literal(&text[offset..end]),
                ));
            };
            slot.write(Int::small(i64::from(digit)).unwrap());
        }
    }
    // SAFETY: both equal-length zips initialized every slot. All written values,
    // including an invalid ASCII byte's unpublished conversion, fit immediate
    // Int storage and own no allocation. Errors leave length zero for cleanup.
    unsafe { values.set_len(length) };
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{
        imre_error_pending, imre_error_take, imre_exception_matches, imre_exception_message,
    };
    use crate::objects::mappings::imre_mapping_iter_next;
    use crate::objects::{imre_seq_append, imre_seq_get_index, imre_seq_new};
    use crate::shared::Shared;
    use crate::{
        imre_list_append, imre_list_get_index, imre_list_len, imre_list_new, imre_list_set_index,
    };
    use num_bigint::BigInt;

    #[test]
    fn periodic_prefix_preserves_phase_and_leaves_the_last_pull() {
        let unit = "a\0界a🙂";
        let text = unit.repeat(8);
        let bytes = text.as_bytes().as_ptr_range();
        for (phase, _) in unit.char_indices() {
            let rest = &text[phase..];
            let remaining = rest.chars().count();
            for limit in 0..=remaining + 3 {
                for needle in [-1, 97, 0, 33] {
                    let project = |ch: char| {
                        if needle < 0 {
                            u64::from(ch as u32)
                        } else {
                            u64::from(ch as i32 == needle)
                        }
                    };
                    let mut next = rest.as_ptr();
                    let mut at = 1;
                    // SAFETY: `rest` starts on a scalar boundary in a sequence
                    // of full rotations. The end and UTF-8 owner stay live.
                    let sum = unsafe {
                        imre_periodic_scalar_prefix(
                            &mut next,
                            bytes.end,
                            Some(&mut at),
                            2 * limit as Word + 1,
                            unit.len() as u64,
                            unit.chars().count() as u64,
                            unit.chars().map(project).sum(),
                            needle,
                        )
                    };
                    let count = at / 2;
                    assert!(count <= remaining.min(limit).saturating_sub(1));
                    assert!(count != 0 || limit <= unit.chars().count());
                    let tail = rest.chars().take(count).map(char::len_utf8).sum::<usize>();
                    assert_eq!(next, rest[tail..].as_ptr());
                    let total = rest.chars().take(count).map(project).sum::<u64>();
                    assert_eq!(sum, 2 * total as Word + 1);
                }
            }
        }
    }

    #[test]
    fn scalar_storage_is_optional_bounded_and_preserves_every_code_point() {
        let text = "a\0é界🙂".repeat(64);
        let bytes = text.as_bytes().as_ptr_range();
        let mut end = bytes.end;
        // SAFETY: each UTF-8 slice is rooted and returned bounds stay paired.
        unsafe {
            let first = imre_decode_scalars(bytes.start, &mut end);
            assert!(!first.is_null());
            let len = end.cast::<u32>().offset_from_unsigned(first);
            assert!(
                std::slice::from_raw_parts(first, len)
                    .iter()
                    .copied()
                    .eq(text.chars().map(u32::from))
            );
            for declined in [
                "".to_owned(),
                "é".to_owned(),
                "a".repeat(128),
                "é".repeat(MAX_SCALARS),
            ] {
                let bytes = declined.as_bytes().as_ptr_range();
                let mut last = bytes.end;
                assert!(imre_decode_scalars(bytes.start, &mut last).is_null());
                assert_eq!(last, bytes.end);
            }
            imre_release_scalars(first.cast_mut(), end.cast());
        }
    }

    #[test]
    fn forward_string_regions_clip_code_point_bounds() {
        for text in ["", "abcd", "éabc", "abcé", "a🙂éz"] {
            let owner = StrOwner::new(Str::new(text));
            let bounds = (0..=text.len() + 1).chain([isize::MAX as usize]);
            for start in bounds.clone() {
                for stop in bounds.clone() {
                    let expected: String = text
                        .chars()
                        .skip(start)
                        .take(stop.saturating_sub(start))
                        .collect();
                    assert_eq!(
                        string_cursor::region(&owner, start as isize, stop as isize),
                        expected
                    );
                }
            }
        }
    }

    fn integer(value: i64) -> Word {
        Int::small(value).unwrap().into_raw()
    }

    #[test]
    fn contiguous_parts_follow_positive_slice_rules_even_for_boxed_bounds() {
        let wide = BigInt::from(1_u8) << 128_u32;
        let bounds = [
            None,
            Some(Int::new(-&wide)),
            Some(Int::new(wide)),
            Some(Int::small(-9).unwrap()),
            Some(Int::small(-1).unwrap()),
            Some(Int::small(0).unwrap()),
            Some(Int::small(2).unwrap()),
            Some(Int::small(7).unwrap()),
        ];
        let words = bounds.each_ref().map(|b| b.as_ref().map_or(0, |n| n.0));
        for length in 0..=9 {
            for first in words {
                for stop in words {
                    // SAFETY: bounds owns every nonzero component until the test finishes.
                    let (span, indices) = unsafe {
                        (
                            contiguous(length, first, stop),
                            SliceIndices::new(length, first, stop, 0)
                                .unwrap_or_else(|_| panic!("unexpected slice error")),
                        )
                    };
                    assert!(span.eq(indices));
                }
            }
        }
    }

    fn indices(length: usize, components: [Option<BigInt>; 3]) -> Vec<usize> {
        let components = components.map(|value| value.map(Int::new));
        let [start, stop, step] = components
            .each_ref()
            .map(|value| value.as_ref().map_or(0, |value| value.0));
        // SAFETY: all component owners remain live while the slice is normalized.
        unsafe { SliceIndices::new(length, start, stop, step) }
            .unwrap_or_else(|_| panic!("unexpected slice error"))
            .collect()
    }

    fn clear_error(kind: Kind, expected: &str) {
        assert_eq!(imre_error_pending(), 1);
        // SAFETY: taking pending transfers one exception owner; reading its
        // message acquires a separate string owner. Each is released by its matching owner.
        unsafe {
            let error = crate::ObjectOwner::from_raw(imre_error_take());
            assert_eq!(
                imre_exception_matches(crate::ObjectOwner::as_ptr(&error), kind as u32),
                1
            );
            let message =
                StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
            assert_eq!(message.as_str(), expected);
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn integer_mapping_owns_canonical_digits_without_retaining_the_source() {
        for (text, expected) in [
            ("", vec![]),
            ("0123456789", (0..10).collect()),
            ("1٢३４𝟝", vec![1, 2, 3, 4, 5]),
            ("\u{10d40}\u{116da}\u{1ccf7}\u{1e5f9}", vec![0, 0, 7, 8]),
        ] {
            let source = StrOwner::new(Str::new(text));
            let weak = StrOwner::downgrade(&source);
            // SAFETY: source stays rooted during conversion. Each checked,
            // nonnull result transfers one independent list owner to Rc.
            unsafe {
                let result = imre_str_int_list(StrOwner::as_ptr(&source));
                assert!(!result.is_null());
                let result = crate::ListOwner::from_raw(result);
                let other = imre_str_int_list(StrOwner::as_ptr(&source));
                assert!(!other.is_null());
                let other = crate::ListOwner::from_raw(other);
                assert!(!crate::ListOwner::ptr_eq(&result, &other));
                assert_eq!(StrOwner::strong_count(&source), 1);
                drop(source);
                assert!(weak.upgrade().is_none());
                result.0.with(|values| {
                    assert_eq!(values.len(), expected.len());
                    for (value, expected) in values.iter().zip(&expected) {
                        assert_eq!(value.as_small(), Some(*expected));
                    }
                });
                if !expected.is_empty() {
                    assert_eq!(
                        imre_list_set_index(crate::ListOwner::as_ptr(&result), 0, integer(9)),
                        1
                    );
                    assert_eq!(
                        Int(imre_list_get_index(crate::ListOwner::as_ptr(&other), 0)).as_small(),
                        Some(expected[0])
                    );
                }
            }
            assert_eq!(imre_error_pending(), 0);
        }
    }

    #[test]
    fn integer_mapping_reports_the_first_invalid_character_with_exact_repr() {
        for (text, literal) in [
            ("12x3y", "'x'"),
            ("12y3x", "'y'"),
            ("1٢x３y", "'x'"),
            ("1x٢\u{11de0}", "'x'"),
            ("+12", "'+'"),
            ("-12", "'-'"),
            ("1_2", "'_'"),
            ("1 2", "' '"),
            ("12\t3", "'\\t'"),
            ("12\0x", "'\\x00'"),
            ("12'\"", "\"'\""),
            ("12\\x", "'\\\\'"),
            ("12²3", "'²'"),
            ("12\u{301}x", "'\u{301}'"),
            ("１２\u{11de0}x", "'\\U00011de0'"),
            ("\u{88f}1", "'\\u088f'"),
        ] {
            let source = StrOwner::new(Str::new(text));
            // SAFETY: the immutable source remains rooted, and each pending
            // exception is consumed before another recoverable call.
            unsafe {
                assert!(imre_str_int_list(StrOwner::as_ptr(&source)).is_null());
            }
            clear_error(
                Kind::ValueError,
                &format!("invalid literal for int() with base 10: {literal}"),
            );
            assert_eq!(source.as_str(), text);
            assert_eq!(StrOwner::strong_count(&source), 1);
        }
    }

    #[test]
    fn integer_mapping_repeatedly_cleans_private_buffers_and_reuses_successes() {
        for text in ["0123456789".repeat(128), "٠١٢٣٤٥٦٧٨٩".repeat(128)] {
            let source = Str::from(text.clone());
            let invalid = Str::from(format!("{text}\0x"));
            for _ in 0..64 {
                // SAFETY: both strings remain rooted. Successful lists are
                // checked before adoption; failed partial results never escape.
                unsafe {
                    let result = imre_str_int_list(&source);
                    assert!(!result.is_null());
                    let result = crate::ListOwner::from_raw(result);
                    assert!(imre_str_int_list(&invalid).is_null());
                    clear_error(
                        Kind::ValueError,
                        "invalid literal for int() with base 10: '\\x00'",
                    );
                    result.0.with(|values| {
                        assert_eq!(values.len(), 1280);
                        for (index, value) in values.iter().enumerate() {
                            assert_eq!(value.as_small(), Some((index % 10) as i64));
                        }
                    });
                }
                assert_eq!(imre_error_pending(), 0);
            }
        }
    }

    #[test]
    fn slices_distinguish_omitted_negative_bounds_and_clamp_large_components() {
        for (components, expected) in [
            ([None, None, None], vec![0, 1, 2, 3, 4]),
            ([None, None, Some(-1)], vec![4, 3, 2, 1, 0]),
            ([None, Some(-1), Some(-1)], vec![]),
            ([Some(-100), Some(100), Some(2)], vec![0, 2, 4]),
            ([Some(-1), Some(-6), Some(-2)], vec![4, 2, 0]),
            ([Some(4), Some(1), Some(-1)], vec![4, 3, 2]),
            ([Some(1), Some(4), Some(-1)], vec![]),
            ([Some(100), Some(-100), Some(-2)], vec![4, 2, 0]),
            ([Some(-100), None, Some(-1)], vec![]),
            ([None, Some(100), Some(-1)], vec![]),
        ] {
            assert_eq!(
                indices(5, components.map(|value| value.map(BigInt::from))),
                expected
            );
        }
        let huge = BigInt::from(1_u8) << 400_u32;
        assert_eq!(
            indices(5, [Some(-&huge), Some(huge.clone()), None]),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            indices(
                5,
                [Some(huge.clone()), Some(-&huge), Some(BigInt::from(-1))]
            ),
            vec![4, 3, 2, 1, 0]
        );
        assert_eq!(indices(5, [None, None, Some(huge.clone())]), vec![0]);
        assert_eq!(indices(5, [None, None, Some(-&huge)]), vec![4]);
        assert!(indices(0, [None, None, Some(-&huge)]).is_empty());
        assert_eq!(
            indices(isize::MAX as usize, [None, None, Some(huge)]),
            vec![0]
        );
        assert_eq!(
            indices(
                isize::MAX as usize,
                [None, None, Some(BigInt::from(isize::MIN))]
            ),
            vec![isize::MAX as usize - 1]
        );
    }

    #[test]
    fn integer_slice_sums_preserve_signed_and_arbitrary_precision_selection() {
        let huge = BigInt::from(1) << 400_u32;
        let mut cases = [
            ([None, None, None], 3),
            ([None, None, Some(-1)], 3),
            ([None, Some(-1), Some(-1)], 0),
            ([Some(-100), Some(100), Some(2)], 6),
            ([Some(-1), Some(-6), Some(-2)], 6),
            ([Some(4), Some(1), Some(-1)], 3),
            ([Some(1), Some(4), Some(-1)], 0),
            ([Some(100), Some(-100), Some(-2)], 6),
            ([Some(-100), None, Some(-1)], 0),
            ([None, Some(100), Some(-1)], 0),
            ([Some(0), Some(2), None], 0),
        ]
        .map(|(components, expected)| (components.map(|value| value.map(BigInt::from)), expected))
        .to_vec();
        cases.extend([
            ([Some(-&huge), Some(huge.clone()), None], 3),
            ([Some(huge.clone()), Some(-&huge), Some((-1).into())], 3),
            ([None, None, Some(huge.clone())], 1),
            ([None, None, Some(-&huge)], 3),
        ]);
        for scale in [BigInt::from(1), huge] {
            let source = List::new(
                [1, -1, 2, -2, 3]
                    .map(|value| Int::new(&scale * value))
                    .into(),
            );
            for (components, expected) in &cases {
                let components = components.clone().map(|value| value.map(Int::new));
                let [start, stop, step] = components
                    .each_ref()
                    .map(|value| value.as_ref().map_or(0, |value| value.0));
                // SAFETY: source and all nullable slice component owners stay
                // rooted. A successful subtotal transfers one integer owner.
                let result = Int(unsafe { imre_list_slice_sum(&source, start, stop, step) });
                assert_eq!(imre_error_pending(), 0);
                assert_eq!(result.big().as_ref(), &(&scale * *expected));
                if *expected == 0 {
                    assert_eq!(result.as_small(), Some(0));
                }
            }
        }
    }

    #[test]
    fn integer_slice_sums_cross_vector_and_remainder_boundaries() {
        for length in [1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 128, 129] {
            for heap_at in [None, Some(0), Some(length / 2), Some(length - 1)] {
                let mut numbers: Vec<BigInt> = (0..length)
                    .map(|at| BigInt::from([i32::MIN, i32::MAX, 1, -1][at % 4]))
                    .collect();
                if let Some(at) = heap_at {
                    numbers[at] = BigInt::from(1) << 400_u32;
                }
                let source = List::new(numbers.iter().cloned().map(Int::new).collect());
                for step in [-2_i64, -1, 1, 2] {
                    let parity = if step < 0 { (length - 1) % 2 } else { 0 };
                    let expected: BigInt = numbers
                        .iter()
                        .enumerate()
                        .filter(|(at, _)| step.abs() == 1 || at % 2 == parity)
                        .map(|(_, value)| value)
                        .sum();
                    // SAFETY: the source and immediate step stay rooted; the
                    // subtotal owns its result across vector and scalar tails.
                    let actual = Int(unsafe { imre_list_slice_sum(&source, 0, 0, integer(step)) });
                    assert_eq!(actual.big().as_ref(), &expected);
                    assert_eq!(imre_error_pending(), 0);
                }
            }
        }
    }

    #[test]
    fn unicode_indexing_and_slicing_use_code_points_and_preserve_error_messages() {
        let source = StrOwner::new(Str::new("aé\0e\u{301}🦀"));
        // SAFETY: every argument stays rooted; each nonnull result transfers one
        // string reference to StrOwner and each failing call clears pending before reuse.
        unsafe {
            for (position, expected) in ["a", "é", "\0", "e", "\u{301}", "🦀"]
                .into_iter()
                .enumerate()
            {
                for index in [position as i64, position as i64 - 6] {
                    let result =
                        StrOwner::from_raw(imre_str_get(StrOwner::as_ptr(&source), integer(index)));
                    assert_eq!(result.as_str(), expected);
                    let code = imre_str_get_codepoint(StrOwner::as_ptr(&source), integer(index));
                    assert_eq!(code, integer(expected.chars().next().unwrap() as i64));
                }
            }
            for at in [6, -7] {
                assert!(imre_str_get(StrOwner::as_ptr(&source), integer(at)).is_null());
                clear_error(Kind::IndexError, "string index out of range");
                assert_eq!(
                    imre_str_get_codepoint(StrOwner::as_ptr(&source), integer(at)),
                    0
                );
                clear_error(Kind::IndexError, "string index out of range");
            }
            let huge = Int::new(BigInt::from(1_u8) << 400_u32);
            assert!(imre_str_get(StrOwner::as_ptr(&source), huge.0).is_null());
            clear_error(
                Kind::IndexError,
                "cannot fit 'int' into an index-sized integer",
            );
            assert_eq!(imre_str_get_codepoint(StrOwner::as_ptr(&source), huge.0), 0);
            clear_error(
                Kind::IndexError,
                "cannot fit 'int' into an index-sized integer",
            );
            for (components, expected) in [
                ([None, None, None], "aé\0e\u{301}🦀"),
                ([None, None, Some(-1)], "🦀\u{301}e\0éa"),
                ([Some(1), Some(5), Some(2)], "ée"),
                ([None, None, Some(2)], "a\0\u{301}"),
                ([Some(5), None, Some(-2)], "🦀eé"),
                ([Some(4), Some(0), Some(-2)], "\u{301}\0"),
                ([Some(1), Some(5), None], "é\0e\u{301}"),
                ([None, Some(-1), Some(-1)], ""),
            ] {
                let [start, stop, step] = components.map(|value| value.map_or(0, integer));
                let result = StrOwner::from_raw(imre_str_slice(
                    StrOwner::as_ptr(&source),
                    start,
                    stop,
                    step,
                ));
                assert_eq!(result.as_str(), expected);
            }
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn zero_slice_step_raises_even_for_empty_sequences_and_recovers() {
        let text = StrOwner::new(Str::new(""));
        // SAFETY: constructors transfer one owner to Rc. All calls borrow these
        // live exact handles, and error pointers are checked before adoption.
        unsafe {
            let list = crate::ListOwner::from_raw(imre_list_new());
            let sequence = crate::ObjectOwner::from_raw(imre_seq_new(3));
            assert!(imre_str_slice(StrOwner::as_ptr(&text), 0, 0, integer(0)).is_null());
            clear_error(Kind::ValueError, "slice step cannot be zero");
            assert!(imre_list_slice(crate::ListOwner::as_ptr(&list), 0, 0, integer(0)).is_null());
            clear_error(Kind::ValueError, "slice step cannot be zero");
            assert_eq!(
                imre_list_slice_sum(crate::ListOwner::as_ptr(&list), 0, 0, integer(0)),
                1
            );
            clear_error(Kind::ValueError, "slice step cannot be zero");
            assert_eq!(
                imre_list_slice_sum(crate::ListOwner::as_ptr(&list), 0, 0, integer(-1)),
                1
            );
            assert_eq!(imre_error_pending(), 0);
            assert!(
                imre_seq_slice(crate::ObjectOwner::as_ptr(&sequence), 0, 0, integer(0)).is_null()
            );
            clear_error(Kind::ValueError, "slice step cannot be zero");
            let empty =
                StrOwner::from_raw(imre_str_slice(StrOwner::as_ptr(&text), 0, 0, integer(-1)));
            assert_eq!(empty.as_str(), "");
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn concatenated_parts_keep_independent_wide_integer_owners() {
        let big = crate::wide_owner(BigInt::from(1_u8) << 300_u32);
        let weak = Shared::downgrade(&big);
        // SAFETY: both source and big remain alive while constructing the
        // result. Every selected integer must outlive both original owners.
        unsafe {
            let value = Shared::as_ptr(&big) as Word;
            let source = crate::ListOwner::from_raw(imre_list_new());
            let list = crate::ListOwner::as_ptr(&source);
            imre_list_append(list, value);
            imre_list_append(list, integer(5));
            let parts = [
                ListPart {
                    source: list.cast(),
                    first: 0,
                    stop: integer(-1),
                },
                ListPart {
                    source: std::ptr::null(),
                    first: value,
                    stop: 0,
                },
                ListPart {
                    source: list.cast(),
                    first: 0,
                    stop: value,
                },
                ListPart {
                    source: list.cast(),
                    first: value,
                    stop: 0,
                },
            ];
            let joined = imre_list_parts(parts.as_ptr(), parts.len());
            assert!(!joined.is_null() && joined != list);
            let result = crate::ListOwner::from_raw(joined);
            drop(source);
            drop(big);
            assert_eq!(Int(imre_list_len(joined)).as_small(), Some(4));
            for i in 0..3 {
                let item = Int(imre_list_get_index(joined, i));
                assert_eq!(item.big().as_ref(), &(BigInt::from(1_u8) << 300_u32));
            }
            assert_eq!(Int(imre_list_get_index(joined, 3)).as_small(), Some(5));
            drop(result);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn concatenated_rows_share_their_inner_owner_after_source_release() {
        // SAFETY: kind 4 denotes an integer list. Both passes see the rooted
        // child and source. The destination takes ownership once per slot.
        unsafe {
            let child = crate::ListOwner::from_raw(imre_list_new());
            let weak = crate::ListOwner::downgrade(&child);
            let list = crate::ListOwner::as_ptr(&child);
            let source = crate::ObjectOwner::from_raw(imre_seq_new(4));
            let rows = crate::ObjectOwner::as_ptr(&source);
            imre_seq_append(rows, list as Word, 4);
            let parts = [
                ListPart {
                    source: rows.cast(),
                    first: 0,
                    stop: 0,
                },
                ListPart {
                    source: std::ptr::null(),
                    first: list as Word,
                    stop: 0,
                },
                ListPart {
                    source: rows.cast(),
                    first: integer(-1),
                    stop: 0,
                },
            ];
            let joined = imre_seq_parts(parts.as_ptr(), parts.len(), 4);
            assert!(!joined.is_null() && joined != rows);
            let result = crate::ObjectOwner::from_raw(joined);
            drop(source);
            imre_list_append(list, integer(13));
            drop(child);
            for i in 0..3 {
                let row = crate::ListOwner::from_raw(imre_seq_get_index(joined, i) as *const List);
                assert_eq!(crate::ListOwner::as_ptr(&row), list);
                assert_eq!(Int(imre_list_get_index(list, 0)).as_small(), Some(13));
            }
            drop(result);
            assert!(weak.upgrade().is_none());
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn integer_list_slices_own_selected_values_after_source_mutation() {
        let big = crate::wide_owner(BigInt::from(1_u8) << 400_u32);
        let weak = Shared::downgrade(&big);
        // SAFETY: source and slice are distinct owned lists. Every selected
        // BigInt gains an independent reference, as does each successful read.
        unsafe {
            let source = crate::ListOwner::from_raw(imre_list_new());
            imre_list_append(
                crate::ListOwner::as_ptr(&source),
                Shared::as_ptr(&big) as Word,
            );
            imre_list_append(crate::ListOwner::as_ptr(&source), integer(7));
            let slice = crate::ListOwner::from_raw(imre_list_slice(
                crate::ListOwner::as_ptr(&source),
                0,
                0,
                integer(-1),
            ));
            let subtotal = Int(imre_list_slice_sum(
                crate::ListOwner::as_ptr(&source),
                0,
                0,
                integer(-1),
            ));
            assert!(!crate::ListOwner::ptr_eq(&source, &slice));
            assert_eq!(
                imre_list_set_index(crate::ListOwner::as_ptr(&source), 0, integer(9)),
                1
            );
            drop((source, big));
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(
                Int(imre_list_get_index(crate::ListOwner::as_ptr(&slice), 0)).as_small(),
                Some(7)
            );
            let saved = Int(imre_list_get_index(crate::ListOwner::as_ptr(&slice), 1));
            drop(slice);
            assert_eq!(saved.big().as_ref(), &(BigInt::from(1_u8) << 400_u32));
            assert_eq!(
                subtotal.big().as_ref(),
                &((BigInt::from(1_u8) << 400_u32) + 7)
            );
            drop(saved);
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn long_contiguous_integer_copies_own_boxed_values_at_every_boundary() {
        for position in [0, 1, 31, 32, 63, 64] {
            let big = crate::wide_owner(BigInt::from(1_u8) << 400_u32);
            let weak = Shared::downgrade(&big);
            // SAFETY: both lists are rooted during access and successful
            // lookups return owned words. The copy outlives the source.
            unsafe {
                let source = crate::ListOwner::from_raw(imre_list_new());
                for i in 0..65 {
                    let item = if i == position {
                        Shared::as_ptr(&big) as Word
                    } else {
                        integer(i as i64)
                    };
                    imre_list_append(crate::ListOwner::as_ptr(&source), item);
                }
                let copy = crate::ListOwner::from_raw(imre_list_slice(
                    crate::ListOwner::as_ptr(&source),
                    0,
                    0,
                    0,
                ));
                drop((source, big));
                assert_eq!(weak.strong_count(), 1);
                let saved = Int(imre_list_get_index(
                    crate::ListOwner::as_ptr(&copy),
                    position,
                ));
                assert_eq!(saved.big().as_ref(), &(BigInt::from(1_u8) << 400_u32));
            }
            assert!(weak.upgrade().is_none());
        }
    }

    #[test]
    fn generic_slices_preserve_shallow_aliases_and_nullable_scalar_descriptors() {
        // SAFETY: a kind-4 sequence stores exact List pointers; slice copies own
        // the same child allocation, while sequence buffers stay independent.
        unsafe {
            let child = crate::ListOwner::from_raw(imre_list_new());
            let weak = crate::ListOwner::downgrade(&child);
            let source = crate::ObjectOwner::from_raw(imre_seq_new(4));
            imre_seq_append(
                crate::ObjectOwner::as_ptr(&source),
                crate::ListOwner::as_ptr(&child) as Word,
                4,
            );
            let slice = crate::ObjectOwner::from_raw(imre_seq_slice(
                crate::ObjectOwner::as_ptr(&source),
                0,
                0,
                0,
            ));
            assert!(!crate::ObjectOwner::ptr_eq(&source, &slice));
            drop(source);
            imre_list_append(crate::ListOwner::as_ptr(&child), integer(17));
            drop(child);
            let saved = crate::ListOwner::from_raw(imre_seq_get_index(
                crate::ObjectOwner::as_ptr(&slice),
                0,
            ) as *const List);
            drop(slice);
            assert_eq!(
                Int(imre_list_len(crate::ListOwner::as_ptr(&saved))).as_small(),
                Some(1)
            );
            assert_eq!(
                Int(imre_list_get_index(crate::ListOwner::as_ptr(&saved), 0)).as_small(),
                Some(17)
            );
            drop(saved);
            assert!(weak.upgrade().is_none());

            for (kind, values) in [
                (0, vec![0, 0]),
                (1, vec![0, 1]),
                (257, vec![0, 1, 2]),
                (258, vec![0, integer(9)]),
            ] {
                let source = crate::ObjectOwner::from_raw(imre_seq_new(kind));
                for &value in &values {
                    imre_seq_append(crate::ObjectOwner::as_ptr(&source), value, kind);
                }
                let slice = crate::ObjectOwner::from_raw(imre_seq_slice(
                    crate::ObjectOwner::as_ptr(&source),
                    0,
                    0,
                    integer(-1),
                ));
                drop(source);
                assert_eq!(
                    slice.0.with(|storage| storage
                        .sequence()
                        .ok()
                        .expect("fixture sequence")
                        .kind
                        .raw()),
                    kind
                );
                for (at, &expected) in values.iter().rev().enumerate() {
                    assert_eq!(
                        imre_seq_get_index(crate::ObjectOwner::as_ptr(&slice), at),
                        expected
                    );
                }
            }
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn specialized_string_pulls_share_position_and_distinguish_nul_from_exhaustion() {
        let source = StrOwner::new(Str::new("a🙂\0"));
        // SAFETY: the cursor acquires the source. The owned string is adopted once.
        unsafe {
            let cursor =
                crate::ObjectOwner::from_raw(imre_str_reverse_iter(StrOwner::as_ptr(&source)));
            let ptr = crate::ObjectOwner::as_ptr(&cursor);
            drop(source);
            assert_eq!(Int(imre_str_iter_next_codepoint(ptr)).as_small(), Some(0));
            let emoji = StrOwner::from_raw(imre_str_iter_next_owned(ptr) as *const Str);
            assert_eq!(emoji.as_str(), "🙂");
            assert_eq!(Int(imre_str_iter_next_codepoint(ptr)).as_small(), Some(97));
            assert_eq!(imre_str_iter_next_codepoint(ptr), 0);
            assert_eq!(imre_str_iter_next_owned(ptr), 0);
        }
    }

    #[test]
    fn string_iterator_roots_its_source_and_yields_independent_owned_code_points() {
        let source = StrOwner::new(Str::new("aé\0e\u{301}🦀"));
        let weak = StrOwner::downgrade(&source);
        // SAFETY: iterator creation acquires the source; every output is adopted
        // once before reusing its slot. Exhausted calls must not touch outputs.
        unsafe {
            let iterator = crate::ObjectOwner::from_raw(imre_str_iter(StrOwner::as_ptr(&source)));
            let indexed = StrOwner::from_raw(imre_str_get(StrOwner::as_ptr(&source), integer(1)));
            drop(source);
            assert_eq!(weak.strong_count(), 1);
            let mut output = 73;
            let mut unused = 91;
            let mut values = Vec::new();
            while imre_mapping_iter_next(
                crate::ObjectOwner::as_ptr(&iterator),
                &mut output,
                &mut unused,
            ) != 0
            {
                values.push(StrOwner::from_raw(output as *const Str));
                assert_eq!(unused, 91);
            }
            output = 73;
            assert_eq!(
                imre_mapping_iter_next(
                    crate::ObjectOwner::as_ptr(&iterator),
                    &mut output,
                    std::ptr::null_mut()
                ),
                0
            );
            assert_eq!(output, 73);
            drop(iterator);
            assert!(weak.upgrade().is_none());
            assert!(StrOwner::ptr_eq(&indexed, &values[1]));
            assert_eq!(
                values
                    .iter()
                    .map(|value| value.as_str())
                    .collect::<Vec<_>>(),
                ["a", "é", "\0", "e", "\u{301}", "🦀"]
            );
        }
        assert_eq!(imre_error_pending(), 0);
    }
}
