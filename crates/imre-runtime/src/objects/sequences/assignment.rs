//! List slice replacement with a snapshot of the incoming owners.
//! The source may alias the destination. No storage borrow spans the
//! release of a displaced element, including when the assignment fails.

use super::{Error, Int, Kind, List, Object, Result, SliceIndices, Words, finish, object};
use smallvec::{Array, SmallVec};

/// pop() converts its argument before checking for an empty receiver.
/// del uses the separate subscript conversion and assignment errors.
fn removal_index(index: &Int, length: usize, delete: bool) -> Result<usize> {
    if delete {
        return crate::assignment_index(crate::list_subscript_index(index)?, length);
    }
    let at = crate::method_index(index)?;
    if length == 0 {
        return Err(Error::new(Kind::IndexError, "pop from empty list"));
    }
    crate::normalized_index(at, length)
        .ok_or_else(|| Error::new(Kind::IndexError, "pop index out of range"))
}

/// # Safety
/// The caller roots an exact integer list and an integer index. The
/// returned owner is transferred to the caller, including for del.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_remove_index(
    list: *const List,
    index: usize,
    delete: u32,
) -> usize {
    // SAFETY: conversion and removal cannot call back into Python.
    let removed = unsafe {
        (&*list).0.with_mut(|values| {
            let at = removal_index(&Int::borrow(index), values.len(), delete != 0)?;
            Ok(values.remove(at).into_raw())
        })
    };
    finish(removed, 0)
}

/// # Safety
/// The caller roots the list and an integer index. Successful removal
/// transfers the word, which can be zero even when no error is pending.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_remove_index(
    list: *const Object,
    index: usize,
    delete: u32,
) -> usize {
    // SAFETY: value conversion and slot movement cannot reenter the list.
    let removed = unsafe {
        object(list).0.with_mut(|storage| {
            let words = storage.sequence_mut()?;
            let at = removal_index(&Int::borrow(index), words.values.len(), delete != 0)?;
            let word = words.values.remove(at);
            words.update_header();
            Ok(word)
        })
    };
    finish(removed, 0)
}

/// Reserve before mutation. Compact the survivors in original order and
/// transfer every removed owner to a buffer dropped outside the list borrow.
/// The placeholder has no owner and is discarded by retain itself.
fn detach<A: Array>(
    target: &mut SmallVec<A>,
    removed: &mut SmallVec<A>,
    indices: SliceIndices,
    placeholder: impl Fn() -> A::Item,
) -> Result<()> {
    if indices.len() == 0 {
        return Ok(());
    }
    removed
        .try_reserve_exact(indices.len())
        .map_err(|_| Error::allocation())?;
    if let Some(range) = indices.contiguous_range() {
        removed.extend(target.drain(range));
    } else {
        let mut source = 0;
        target.retain(|item| {
            let delete = indices.position_of(source).is_some();
            source += 1;
            if delete {
                removed.push(std::mem::replace(item, placeholder()));
            }
            !delete
        });
        // Words are dropped back to front. CPython releases an extended
        // slice from the lowest affected index to the highest.
        removed.reverse();
    }
    Ok(())
}

/// # Safety
/// The integer list and any nonzero integer bounds remain rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_delete_slice(
    list: *const List,
    start: usize,
    stop: usize,
    step: usize,
) {
    let mut removed = SmallVec::new();
    // SAFETY: no bound conversion or compaction can invoke user code.
    let result = unsafe {
        (&*list).0.with_mut(|values| {
            let indices = SliceIndices::new(values.len(), start, stop, step)?;
            detach(values, &mut removed, indices, || Int::small(0).unwrap())
        })
    };
    finish(result, ());
}

/// # Safety
/// The list and any nonzero integer bounds remain rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_delete_slice(
    list: *const Object,
    start: usize,
    stop: usize,
    step: usize,
) {
    // SAFETY: the removed buffer has the original element kind. Transfer
    // it out of the borrow before any displaced owner can be released.
    let result = unsafe {
        object(list).0.with_mut(|storage| {
            let words = storage.sequence_mut()?;
            let indices = SliceIndices::new(words.values.len(), start, stop, step)?;
            let mut removed = Words::new(words.kind.raw());
            detach(&mut words.values, &mut removed.values, indices, || 0)?;
            words.update_header();
            Ok(removed)
        })
    };
    finish(result.map(drop), ());
}

/// A list reverse iterator remembers its first index at construction.
/// A subsequent growth leaves that index unchanged. If the list shrank
/// past the first index, the first next() reports exhaustion.
fn snapshot<A: Array>(
    values: &SmallVec<A>,
    reverse: Option<usize>,
    mut acquire: impl FnMut(&A::Item) -> A::Item,
) -> Result<SmallVec<A>> {
    let mut result = SmallVec::new();
    let count = reverse.unwrap_or(values.len());
    if count <= values.len() {
        result
            .try_reserve_exact(count)
            .map_err(|_| Error::allocation())?;
        if reverse.is_some() {
            result.extend(values[..count].iter().rev().map(acquire));
        } else {
            result.extend(values.iter().map(&mut acquire));
        }
    }
    Ok(result)
}

/// Both buffers own their elements. Move displaced items to the input
/// buffer, reserving all capacity before the first write to either list.
fn replace<A: Array>(
    target: &mut SmallVec<A>,
    source: &mut SmallVec<A>,
    indices: SliceIndices,
) -> Result<()> {
    let old = indices.len();
    let new = source.len();
    if indices.reverse || indices.stride != 1 {
        if new != old {
            return Err(Error::new(
                Kind::ValueError,
                format!("attempt to assign sequence of size {new} to extended slice of size {old}"),
            ));
        }
        for (at, item) in indices.zip(source) {
            std::mem::swap(&mut target[at], item);
        }
        return Ok(());
    }
    let start = indices.at;
    let overlap = old.min(new);
    if new > old {
        target
            .try_reserve(new - old)
            .map_err(|_| Error::allocation())?;
    } else if old > new {
        source
            .try_reserve(old - new)
            .map_err(|_| Error::allocation())?;
    }
    target[start..start + overlap].swap_with_slice(&mut source[..overlap]);
    if new > old {
        target.extend(source.drain(old..));
        target[start + old..].rotate_right(new - old);
    } else if old > new {
        source.extend(target.drain(start + new..start + old));
    }
    Ok(())
}

/// # Safety
/// A nonzero word is a rooted native integer holding a list length.
unsafe fn reverse_length(word: usize) -> Option<usize> {
    // SAFETY: all list lengths fit the small nonnegative integer range.
    (word != 0).then(|| unsafe { Int::borrow(word) }.as_small().unwrap() as usize)
}

/// # Safety
/// Both rooted lists contain integers. The reverse length and slice bounds
/// are omitted (zero) or rooted integers. All arguments stay live until return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_assign_slice(
    source: *const List,
    reverse: usize,
    target: *const List,
    start: usize,
    stop: usize,
    step: usize,
) {
    // SAFETY: the immutable borrow ends before the destination is borrowed.
    let input = unsafe {
        let length = reverse_length(reverse);
        (&*source)
            .0
            .with(|values| snapshot(values, length, Int::clone))
    };
    let result = input.and_then(|mut items| {
        // SAFETY: mutation and bound normalization run without callbacks.
        // The snapshot owns the displaced integers after the borrow ends.
        unsafe {
            (&*target).0.with_mut(|values| {
                let indices = SliceIndices::new(values.len(), start, stop, step)?;
                replace(values, &mut items, indices)
            })
        }
    });
    finish(result, ());
}

/// # Safety
/// Source and target are rooted lists with the same element layout.
/// Nonzero bounds and reverse lengths are rooted integers. The compiler
/// excludes insertions that would introduce cycles in native storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_seq_assign_slice(
    source: *const Object,
    reverse: usize,
    target: *const Object,
    start: usize,
    stop: usize,
    step: usize,
) {
    // SAFETY: acquire retains each borrowed word before ending the read.
    let input: Result<Words> = unsafe {
        let length = reverse_length(reverse);
        object(source).0.with(|storage| {
            let values = storage.sequence()?;
            let mut items = Words::new(values.kind.raw());
            items.values = snapshot(&values.values, length, |&word| {
                values.kind.acquire(word).into_word()
            })?;
            Ok(items)
        })
    };
    let result = input.and_then(|mut items| {
        // SAFETY: the fresh snapshot handles self-assignment. Swaps and
        // header updates transfer owners without dropping any borrowed word.
        unsafe {
            object(target).0.with_mut(|storage| {
                let values = storage.sequence_mut()?;
                values.check_kind(items.kind.raw());
                let indices = SliceIndices::new(values.values.len(), start, stop, step)?;
                replace(&mut values.values, &mut items.values, indices)?;
                values.update_header();
                Ok(())
            })
        }
    });
    finish(result, ());
}
