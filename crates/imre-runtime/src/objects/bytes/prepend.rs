//! For a local whose only updates prepend bytes and whose only observer is
//! the final reader. Store concatenated bytes backwards so that adding a
//! prefix never moves the existing suffix. Wait for two nonempty operands
//! before creating private storage. This preserves the identity of x + b"".

#[cfg(test)]
mod tests;

use super::{Error, Result, SliceIndices, checked_byte, try_copied_bytes};
use crate::{Bytes, BytesOwner};

/// Borrow the slot's reference to its unpublished, uniquely owned result.
unsafe fn edit_private<R>(slot: &mut *const Bytes, edit: impl FnOnce(&mut Vec<u8>) -> R) -> R {
    // SAFETY: temporarily take the only reference from the slot.
    let mut owner = unsafe { BytesOwner::from_raw(*slot) };
    let result = BytesOwner::get_mut(&mut owner)
        .expect("private prepend buffer")
        .edit(edit);
    *slot = BytesOwner::into_raw(owner);
    result
}

/// When reversed is set, the slot owns private bytes disjoint from prefix.
/// If supplied, whole owns exactly the prefix bytes.
/// None means the slot can keep its current handle.
#[inline]
unsafe fn prepend(
    slot: &mut *const Bytes,
    reversed: &mut u8,
    prefix: &[u8],
    whole: Option<*const Bytes>,
) -> Result<Option<BytesOwner>> {
    if prefix.is_empty() {
        return Ok(None);
    }
    if *reversed != 0 {
        // SAFETY: no other handle or borrowed span can see this result.
        return unsafe {
            edit_private(slot, |data| {
                data.try_reserve(prefix.len())
                    .map_err(|_| Error::memory_error())?;
                data.extend(prefix.iter().rev());
                Ok(None)
            })
        };
    }
    // SAFETY: the slot still owns this ordinary immutable suffix.
    let suffix = unsafe { &**slot };
    if suffix.is_empty() {
        return match whole {
            // SAFETY: a full slice keeps the exact rooted source.
            Some(source) => Ok(Some(unsafe { BytesOwner::acquire(source) })),
            None => try_copied_bytes(prefix).map(Some),
        };
    }
    let mut data = Vec::new();
    // Both lengths fit isize. Vec rejects a sum greater than isize::MAX.
    data.try_reserve(suffix.len() + prefix.len())
        .map_err(|_| Error::memory_error())?;
    data.extend(suffix.iter().rev());
    data.extend(prefix.iter().rev());
    let next = BytesOwner::try_new(data).map_err(|_| Error::memory_error())?;
    *reversed = 1;
    Ok(Some(next))
}

/// Commit after all prefix borrows end. Even a prefix sourced from the slot
/// itself remains valid until its final byte has been read.
#[inline]
unsafe fn commit(slot: &mut *const Bytes, result: Result<Option<BytesOwner>>) -> i32 {
    match result {
        Ok(Some(next)) => {
            let old = std::mem::replace(slot, BytesOwner::into_raw(next));
            // SAFETY: consume the displaced slot reference exactly once.
            drop(unsafe { BytesOwner::from_raw(old) });
        }
        Ok(None) => {}
        Err(error) => return error.returning(0),
    }
    1
}

/// # Safety
/// Supply exclusive, disjoint stack slots holding an owned Bytes handle and
/// a byte flag initially zero. Until finish, access the result only through
/// these updates or its final release. Root the source and any nonzero Int
/// bounds. Neither the source nor any other alias may borrow private storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_prepend_slice(
    slot: *mut *const Bytes,
    reversed: *mut u8,
    source: *const Bytes,
    start: usize,
    stop: usize,
) -> i32 {
    // SAFETY: the caller roots the immutable source, suffix and optional
    // bounds until commit. The omitted step guarantees a contiguous range.
    unsafe {
        let bytes = &*source;
        let result = SliceIndices::new(bytes.len(), start, stop, 0).and_then(|slice| {
            let range = slice.contiguous_range().unwrap();
            let whole = (range.len() == bytes.len()).then_some(source);
            prepend(&mut *slot, &mut *reversed, &bytes[range], whole)
        });
        commit(&mut *slot, result)
    }
}

/// # Safety
/// Same slot contract as imre_bytes_prepend_slice. Supply a canonical Int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_prepend_int(
    slot: *mut *const Bytes,
    reversed: *mut u8,
    digit: usize,
) -> i32 {
    // SAFETY: exclusive slots and a prefix that lives on this stack.
    unsafe {
        let result =
            checked_byte(digit).and_then(|byte| prepend(&mut *slot, &mut *reversed, &[byte], None));
        commit(&mut *slot, result)
    }
}

/// # Safety
/// Supply the two slots from the same accumulator before exposing its value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_prepend_finish(slot: *mut *const Bytes, reversed: *mut u8) {
    // SAFETY: the flag can only be set on an unpublished, private result.
    unsafe {
        if *reversed != 0 {
            edit_private(&mut *slot, |data| data.reverse());
            *reversed = 0;
        }
    }
}
