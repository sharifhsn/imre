//! Small list expressions with a single source do not need an array
//! of normalized spans. Keep the block-polling path for larger copies.
//! All inputs have already been evaluated, in order, by the caller.

use super::*;

/// [word] + values. Avoid materializing a slice or a temporary singleton.
///
/// # Safety
/// Non-null sources are rooted integer lists. A null source denotes a
/// live integer owner. No read borrow crosses a call into the program.
#[inline]
pub(super) unsafe fn prepend_int(parts: &[ListPart]) -> Option<Result<*const List>> {
    let [first, rest] = parts else { return None };
    if !first.source.is_null() || rest.source.is_null() || rest.first != 0 || rest.stop != 0 {
        return None;
    }
    // SAFETY: the input remains rooted, and the new list is private. The
    // allocator and integer clones cannot change the source through aliases.
    unsafe {
        (*rest.source.cast::<List>()).0.with(|input| {
            if input.len() >= 4096 {
                return None;
            }
            Some((|| {
                super::super::stdlib::check_interrupt()?;
                let total = input.len() + 1;
                let buffer = if total > crate::INLINE_INTS {
                    crate::take_list_buffer(total)
                } else {
                    Vec::new()
                };
                let mut owner = crate::try_new_list(buffer).map_err(|_| Error::memory_error())?;
                let list = crate::ListOwner::get_mut(&mut owner).expect("new list is private");
                let output = list.0.words.0.get_mut();
                output
                    .try_reserve_exact(total)
                    .map_err(|_| Error::allocation())?;
                output.push((*Int::borrow(first.first)).clone());
                output.extend(input.iter().cloned());
                Ok(crate::ListOwner::into_raw(owner))
            })())
        })
    }
}

/// rows[:a] + [row] + rows[b:] or [row] + rows. The endpoints are
/// independent and may overlap, be negative, or exceed the index domain.
///
/// # Safety
/// Each non-null source is a materialized sequence of exact integer lists.
/// A singleton holds a rooted row. Every nonzero bound is a rooted integer.
#[inline]
pub(super) unsafe fn insert_row(parts: &[ListPart]) -> Option<Result<*const Object>> {
    let (a, row, tail) = match parts {
        [row, rest] if !rest.source.is_null() && rest.first == 0 && rest.stop == 0 => {
            (None, row, rest)
        }
        [prefix, row, rest]
            if prefix.source == rest.source
                && !rest.source.is_null()
                && prefix.first == 0
                && rest.stop == 0 =>
        {
            (Some(prefix.stop), row, rest)
        }
        _ => return None,
    };
    if !row.source.is_null() {
        return None;
    }
    // SAFETY: the live materialized source cannot be mutated during this
    // copy. Retain one owner per actual occurrence, including overlaps.
    unsafe {
        object(tail.source.cast()).0.with(|storage| {
            let Storage::Sequence(sequence) = storage else {
                return None;
            };
            sequence.check_kind(4);
            let input = sequence.values.as_slice();
            if input.len() > 2047 {
                return None;
            }
            Some((|| {
                super::super::stdlib::check_interrupt()?;
                let first = a.map_or(0..0, |stop| contiguous(input.len(), 0, stop));
                let last = contiguous(input.len(), tail.first, 0);
                let total = first.len() + last.len() + 1;
                let mut result = Words::new(4);
                result
                    .values
                    .try_reserve_exact(total)
                    .map_err(|_| Error::allocation())?;
                // One pass over the source owners and one publication of
                // the destination length. In particular a shared row in both
                // slices needs a separate owner for each occurrence.
                let mut out = result.values.as_mut_ptr();
                let start = out;
                for &word in input[first].iter().chain([&row.first]).chain(&input[last]) {
                    // SAFETY: the three disjoint destination regions contain
                    // exactly total words, reserved above. Both sources stay
                    // rooted throughout and no callback runs during a retain.
                    if word != 0 {
                        crate::ListOwner::increment_strong_count(word as *const crate::List);
                    }
                    out.write(word);
                    out = out.add(1);
                }
                debug_assert_eq!(out, start.add(total));
                result.values.set_len(total);
                crate::ObjectOwner::try_new(Object(StorageCell::new(result.into_storage())))
                    .map(crate::ObjectOwner::into_raw)
                    .map_err(|_| Error::memory_error())
            })())
        })
    }
}
