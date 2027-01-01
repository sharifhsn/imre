//! Scalar sorting, callback-based sorting, and UTF-8 builders.
use crate::Word;

pub(super) mod comparator;
mod join_ints;
pub(super) use join_ints::join_decimal;

use crate::StrOwner;
use std::cmp::Ordering;
use std::fmt::{self, Write};

use smallvec::SmallVec;

use super::words::WordKind;
use super::{Bytes, Error, Kind, List, Object, Storage, StorageCell, Str, Words, fail, object};

/// # Safety
/// Both operands are rooted lists of exact strings. They may alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_list_concat(
    left: *const Object,
    right: *const Object,
) -> *const Object {
    // SAFETY: no mutation or callback occurs while borrowing the operands.
    let copy = unsafe {
        object(left).0.with(|left| {
            object(right)
                .0
                .with(|right| Words::copy_strings([left.sequence()?, right.sequence()?]))
        })
    };
    let result = copy.and_then(|words| {
        crate::ObjectOwner::try_new(Object(StorageCell::new(words.into_storage())))
            .map(crate::ObjectOwner::into_raw)
            .map_err(|_| Error::memory_error())
    });
    crate::finish(result, std::ptr::null())
}

/// Sorts original indices instead of moving key owners. Reversing comparison,
/// rather than the finished sequence, preserves the order of equal keys.
pub(super) fn ordered_indices(
    length: usize,
    reverse: bool,
    compare: impl Fn(usize, usize) -> Ordering,
) -> Option<SmallVec<[usize; 4]>> {
    let mut indices = SmallVec::new();
    indices.try_reserve_exact(length).ok()?;
    indices.extend(0..length);
    let cmp = |&left: &usize, &right: &usize| {
        let order = compare(left, right);
        if reverse { order.reverse() } else { order }
    };
    if !insert_near_sorted(&mut indices, &cmp) {
        indices.sort_unstable_by(cmp);
        // Restore encounter order in ties even for reverse sorts.
        for equal in indices.chunk_by_mut(|&left, &right| compare(left, right).is_eq()) {
            equal.sort_unstable();
        }
    }
    Some(indices)
}

fn insert_near_sorted(indices: &mut [usize], cmp: &impl Fn(&usize, &usize) -> Ordering) -> bool {
    // Insert across short inversions without moving owners or comparing equal
    // keys a second time. Spend at most one swap per element plus a small
    // startup allowance. Restore the original range if the budget runs out
    // so the general sort can still recognize descending runs.
    let mut budget = 8_usize;
    for end in 1..indices.len() {
        budget += 1;
        let mut i = end;
        while i > 0 && cmp(&indices[i], &indices[i - 1]).is_lt() {
            if budget == 0 {
                for (index, slot) in indices[..=end].iter_mut().enumerate() {
                    *slot = index;
                }
                return false;
            }
            indices.swap(i, i - 1);
            i -= 1;
            budget -= 1;
        }
    }
    true
}

/// Pack lexicographic order for pairs of signed 32-bit integers. Flipping
/// each sign bit maps signed order to unsigned order, including i32::MIN.
/// Look at every field before sorting. A single wider or boxed value keeps
/// the original arbitrary-precision comparator for the entire list.
///
/// # Safety
/// All words root initialized tuples of the same ordered shape.
unsafe fn integer_pairs(words: &[Word]) -> Option<Vec<u64>> {
    // SAFETY: every key in the list uses the same compiler-provided layout.
    let layout = unsafe { super::records::descriptor(*words.first()? as *const Word) };
    if layout.len() != 2
        // SAFETY: the descriptor has a kind for each of the two fields.
        || unsafe { layout.kinds.cast::<[u32; 2]>().read() } != [2, 2]
    {
        return None;
    }
    let mut packed = Vec::new();
    packed.try_reserve_exact(words.len()).ok()?;
    for &word in words {
        // SAFETY: both non-nullable integer fields use native word storage.
        let [a, b] = unsafe { (word as *const [Word; 2]).read() };
        if a & b & 1 == 0 {
            return None;
        }
        let a = i32::try_from(a as i64 >> 1).ok()? as u32;
        let b = i32::try_from(b as i64 >> 1).ok()? as u32;
        packed.push(((u64::from(a) << 32) | u64::from(b)) ^ 0x8000_0000_8000_0000);
    }
    Some(packed)
}

/// Tuple comparison may run out of traversal space. Merge indices in scratch
/// storage so an error can leave the caller's list and all its owners untouched.
unsafe fn tuple_key_order(words: &[Word], reverse: bool) -> Option<SmallVec<[usize; 4]>> {
    if words.len() >= 16
        // SAFETY: the caller roots the exact tuple keys throughout the read.
        && let Some(keys) = unsafe { integer_pairs(words) }
    {
        return ordered_indices(keys.len(), reverse, |a, b| keys[a].cmp(&keys[b]));
    }
    let mut order = SmallVec::<[usize; 4]>::new();
    order.try_reserve_exact(words.len()).ok()?;
    order.extend(0..words.len());
    let mut scratch = SmallVec::<[usize; 4]>::new();
    scratch.try_reserve_exact(words.len()).ok()?;
    scratch.resize(words.len(), 0);
    let mut width = 1;
    while width < words.len() {
        for (input, output) in order.chunks(2 * width).zip(scratch.chunks_mut(2 * width)) {
            let (mut left, mut right) = input.split_at(width.min(input.len()));
            let mut slots = output.iter_mut();
            while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
                // SAFETY: the key list roots all tuples of this exact ordered shape.
                let cmp = unsafe {
                    super::values::tuple_order(words[a] as *const Word, words[b] as *const Word)
                }?;
                let first = if (if reverse { cmp.reverse() } else { cmp }).is_le() {
                    &mut left
                } else {
                    &mut right
                };
                *slots.next().unwrap() = first[0];
                *first = &first[1..];
            }
            slots
                .into_slice()
                .copy_from_slice(if left.is_empty() { right } else { left });
        }
        std::mem::swap(&mut order, &mut scratch);
        width *= 2;
    }
    Some(order)
}

/// Walks each cycle with owner-preserving swaps, marking visited indices in the permutation.
fn permute<T>(values: &mut [T], order: &mut [usize]) {
    permute_with(values.len(), order, |a, b| values.swap(a, b));
}

fn permute_with(len: usize, order: &mut [usize], mut swap: impl FnMut(usize, usize)) {
    if len != order.len() {
        fail("SystemError", "sort key count differs from value count");
    }
    for start in 0..len {
        let mut current = start;
        while order[current] != current {
            let next = std::mem::replace(&mut order[current], current);
            if next == start {
                break;
            }
            swap(current, next);
            current = next;
        }
    }
}

/// Long path-like strings often share the same leading bytes. For a large
/// stable sort, find that prefix once before comparing the remaining bytes.
///
pub(super) enum StringSort {
    Stable { reverse: bool },
    Distinct,
}

pub(super) fn stable_sort<T: Copy>(values: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    // Short runs commonly have only one displaced element. Preserve owners
    // even on unwind and keep equal keys in encounter order in both directions.
    // No scratch allocation or auxiliary merge is needed for this bound.
    if values.len() <= 8 {
        for end in 1..values.len() {
            let mut pos = end;
            while pos != 0 && compare(&values[pos], &values[pos - 1]).is_lt() {
                values.swap(pos, pos - 1);
                pos -= 1;
            }
        }
        return;
    }
    // Glidesort needs at least 48 scratch elements to avoid internal allocation.
    // A stack buffer also lets a large sort finish when the heap is full.
    let mut local = [std::mem::MaybeUninit::uninit(); 64];
    let mut heap = Vec::<T>::new();
    let scratch = if values.len() <= 128 || heap.try_reserve_exact(values.len()).is_err() {
        local.as_mut_slice()
    } else {
        heap.spare_capacity_mut()
    };
    glidesort::sort_with_buffer_by(values, scratch, compare);
}

/// # Safety
/// Each word is an immutable string rooted for the entire sort.
pub(super) unsafe fn sort_strings(values: &mut [Word], mode: StringSort) {
    // SAFETY: the list keeps these owners live, including while they move.
    sort_string_words(values, mode, |word| unsafe {
        (&*(word as *const Str)).as_bytes()
    });
}

fn sort_string_words<'a>(values: &mut [Word], mode: StringSort, bytes: impl Fn(Word) -> &'a [u8]) {
    let skip = shared_prefix(values.iter().map(|&word| bytes(word)));
    let compare = |&left: &Word, &right: &Word| bytes(left)[skip..].cmp(&bytes(right)[skip..]);
    match mode {
        StringSort::Stable { reverse } => {
            stable_sort(values, |left, right| {
                if reverse {
                    compare(right, left)
                } else {
                    compare(left, right)
                }
            });
        }
        StringSort::Distinct => sort_distinct_words(values, compare),
    }
}

/// Merge a handful of ascending runs with a fallible scratch buffer. Random
/// input and a failed reservation both use the allocation-free general sort.
fn sort_distinct_words(values: &mut [Word], compare: impl Fn(&Word, &Word) -> std::cmp::Ordering) {
    let mut breaks = smallvec::SmallVec::<[usize; 8]>::new();
    for index in 1..values.len() {
        if compare(&values[index - 1], &values[index]).is_gt() {
            if breaks.len() == breaks.capacity() {
                values.sort_unstable_by(compare);
                return;
            }
            breaks.push(index);
        }
    }
    let mut scratch = Vec::new();
    let ends = breaks
        .iter()
        .copied()
        .skip(1)
        .chain(std::iter::once(values.len()));
    for (&split, end) in breaks.iter().zip(ends) {
        if end - split <= 8 {
            for index in split..end {
                let word = values[index];
                let dest = values[..index].partition_point(|other| compare(other, &word).is_lt());
                values[dest..=index].rotate_right(1);
            }
            continue;
        }
        scratch.clear();
        if scratch.try_reserve_exact(split).is_err() {
            values.sort_unstable_by(compare);
            return;
        }
        scratch.extend_from_slice(&values[..split]);
        let (mut left, mut right) = (0, split);
        for dest in 0..end {
            if left == split {
                // The unconsumed right suffix already starts at its final position.
                break;
            }
            if right < end && compare(&values[right], &scratch[left]).is_lt() {
                values[dest] = values[right];
                right += 1;
            } else {
                values[dest] = scratch[left];
                left += 1;
            }
        }
    }
}

/// Returns a byte prefix shared by every key only when its removal pays for a
/// large sort. UTF-8 byte order after an identical prefix is unchanged.
pub(super) fn shared_prefix<'a>(mut keys: impl ExactSizeIterator<Item = &'a [u8]>) -> usize {
    if keys.len() < 64 {
        return 0;
    }
    let mut prefix = keys.next().unwrap();
    for candidate in keys {
        if !candidate.starts_with(prefix) {
            let end = prefix
                .iter()
                .zip(candidate)
                .take_while(|(a, b)| a == b)
                .count();
            if end < 16 {
                return 0;
            }
            prefix = &prefix[..end];
        }
    }
    if prefix.len() < 16 { 0 } else { prefix.len() }
}

/// # Safety
/// Both words are rooted canonical integers for this comparison.
pub(super) unsafe fn compare_int(left: Word, right: Word) -> Ordering {
    if left & right & 1 != 0 {
        (left as i64).cmp(&(right as i64))
    } else {
        // SAFETY: the caller keeps both arbitrary-precision integers alive.
        unsafe { crate::imre_int_compare(left, right) }.cmp(&0)
    }
}

/// # Safety
/// Both words root exact lists of integers. No key callback or mutation
/// overlaps the comparison. The two lists may be the same object.
unsafe fn compare_rows(left: Word, right: Word) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    // SAFETY: both owners remain live during this short read. The sort
    // starts only after all key callbacks have finished mutating the rows.
    unsafe {
        let a = &*(left as *const List);
        let b = &*(right as *const List);
        a.0.with_pair(&b.0, |a, b| {
            for (x, y) in a.iter().zip(b) {
                let order = compare_int(x.0, y.0);
                if order != Ordering::Equal {
                    return order;
                }
            }
            a.len().cmp(&b.len())
        })
    }
}

/// # Safety
/// Both words are rooted keys of the exact ordered kind. No mutation
/// or callback overlaps the comparison.
pub(super) unsafe fn compare_key(kind: u32, left: Word, right: Word) -> Ordering {
    // SAFETY: the compiler proves the representation and the caller roots the operands.
    unsafe {
        match kind {
            1 => left.cmp(&right),
            2 => compare_int(left, right),
            4 => compare_rows(left, right),
            5 => super::paths::compare(left, right),
            10 => super::string_enums::compare(left, right),
            3 => (&*(left as *const Str)).cmp(&*(right as *const Str)),
            8 => (&*(left as *const Bytes)).cmp(&*(right as *const Bytes)),
            _ => fail("SystemError", "unsupported sort key representation"),
        }
    }
}

/// # Safety
/// `keys` is a rooted list with the exact nonnullable ordered element kind.
/// No mutation or callback overlaps the short immutable storage access.
unsafe fn key_order(keys: *const (), kind: u32, reverse: bool) -> Option<SmallVec<[usize; 4]>> {
    if kind == 2 {
        // SAFETY: integer lists have their separate exact runtime allocation.
        return unsafe {
            (&*keys.cast::<List>()).0.with(|values| {
                ordered_indices(values.len(), reverse, |left, right| {
                    compare_int(values[left].0, values[right].0)
                })
            })
        };
    }
    // SAFETY: only the owned permutation escapes, never a reference to key storage.
    unsafe {
        object(keys.cast()).0.with(|storage| {
            let values = storage.sequence().ok()?;
            values.check_kind(kind);
            if kind == 6 {
                return tuple_key_order(&values.values, reverse);
            }
            ordered_indices(values.values.len(), reverse, |left, right| {
                compare_key(kind, values.values[left], values.values[right])
            })
        })
    }
}

/// Both lists are rooted, distinct and free of borrows, including raw loop windows.
unsafe fn swap_int_buffers(list: &List, saved: &List) {
    list.0.flags.swap(&saved.0.flags);
    // SAFETY: both buffers are exclusively accessible and travel with their flags.
    unsafe { std::ptr::swap(list.0.words.0.get(), saved.0.words.0.get()) };
}

/// Transfers a list's elements to a new owner, leaving its existing aliases
/// observing an empty list while Python key callbacks execute.
///
/// # Safety
/// The caller roots the exact list and supplies its element representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sort_detach(list: *const (), kind: u32) -> *const () {
    if kind == 2 {
        let Ok(saved) = crate::try_new_list(Vec::new()) else {
            return super::Error::allocation().returning(std::ptr::null());
        };
        saved.0.flags.set(crate::SORTING_EMPTY);
        // SAFETY: the new owner is private and no callback runs during the swap.
        unsafe { swap_int_buffers(&*list.cast::<List>(), &saved) };
        crate::ListOwner::into_raw(saved).cast()
    } else {
        // SAFETY: the descriptor and cached length travel with their owners.
        let saved = unsafe {
            object(list.cast()).0.with_mut(|storage| {
                let words = if storage.sequence_storage().rows().is_some() {
                    debug_assert_eq!(kind, 6);
                    storage.sequence_storage_mut()
                } else {
                    let words = storage.sequence_mut()?;
                    words.check_kind(kind);
                    words
                };
                let owner = crate::ObjectOwner::try_new(Object(StorageCell::new(
                    Storage::Sequence(Words::sorting_empty(kind)),
                )))
                .map_err(|_| super::Error::allocation())?;
                owner
                    .0
                    .with_mut(|temporary| std::mem::swap(words, temporary.sequence_storage_mut()));
                Ok(crate::ObjectOwner::into_raw(owner).cast())
            })
        };
        crate::finish(saved, std::ptr::null())
    }
}

/// Allocate an unpublished destination-typed list for converting an exact list.
#[unsafe(no_mangle)]
pub extern "C" fn imre_list_extend_buffer(kind: u32) -> *const () {
    let owner = if kind == 2 {
        crate::ListOwner::try_new(List::new(Vec::new()))
            .map(|owner| crate::ListOwner::into_raw(owner).cast())
    } else {
        crate::ObjectOwner::try_new(Object(StorageCell::new(Words::new(kind).into_storage())))
            .map(|owner| crate::ObjectOwner::into_raw(owner).cast())
    };
    super::exceptions::finish(owner.map_err(|_| Error::memory_error()), std::ptr::null())
}

/// Publish a private source snapshot only after the destination can hold every item.
fn extend_snapshot(target: &mut Words, mut source: Words) -> super::exceptions::Result<()> {
    if let Some(rows) = source.rows() {
        if rows.len() == 0 {
            return Ok(());
        }
        if target.rows().is_none() && target.plan().is_none() && target.values.is_empty() {
            *target = source;
            return Ok(());
        }
    } else {
        source.resolve_mut()?;
        if source.values.is_empty() {
            return Ok(());
        }
    }
    if let Some(rows) = target.rows_mut() {
        if let Some(other) = source.rows() {
            rows.extend((0..other.len()).map(|at| other.row(at)))?;
        } else {
            let width = rows.layout().len();
            rows.extend(source.values.iter().map(|&word| {
                // SAFETY: the snapshot contains rooted records of this exact layout.
                unsafe { std::slice::from_raw_parts(word as *const Word, width) }
            }))?;
        }
    } else {
        if let Some(rows) = source.rows() {
            source = rows.try_boxed_words()?;
        }
        target.resolve_mut()?;
        target
            .values
            .try_reserve(source.values.len())
            .map_err(|_| Error::memory_error())?;
        target.values.append(&mut source.values);
    }
    target.forget_order();
    target.update_header();
    Ok(())
}

/// Extend from an evaluated exact-list snapshot. Its elements can be transferred
/// because the compiler created the slice or conversion buffer without exposing it.
///
/// # Safety
/// Both pointers are rooted lists of the same exact element layout. The snapshot
/// is private and distinct from the receiver, including for self-extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_extend_snapshot(
    list: *const (),
    kind: u32,
    snapshot: *const (),
) {
    debug_assert_ne!(list, snapshot);
    // SAFETY: the compiler selects the representation and roots the separate lists.
    let result = unsafe {
        if kind == 2 {
            let added = (&*snapshot.cast::<List>()).0.with_mut(std::mem::take);
            (&*list.cast::<List>()).0.with_mut(|values| {
                values
                    .try_reserve(added.len())
                    .map_err(|_| Error::memory_error())?;
                values.extend(added);
                Ok(())
            })
        } else {
            let source = object(snapshot.cast()).0.with_mut(|storage| {
                std::mem::replace(storage.sequence_storage_mut(), Words::new(kind))
            });
            object(list.cast())
                .0
                .with_mut(|storage| extend_snapshot(storage.sequence_storage_mut(), source))
        }
    };
    super::exceptions::finish(result, ());
}

/// Extending from an iterator without a length hint modifies the temporary
/// list even when it yields nothing. An ordinary destination needs no mutation.
///
/// # Safety
/// The argument is a rooted list with the supplied element representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_extend_unhinted(list: *const (), kind: u32) {
    if kind == 2 {
        // SAFETY: the caller roots an exact integer list.
        let flags = unsafe { &(*list.cast::<List>()).0.flags };
        flags.set(flags.get() & !crate::SORTING_EMPTY);
    } else {
        // SAFETY: the real length stays unchanged at zero.
        unsafe {
            object(list.cast()).0.with_mut(|storage| {
                let words = storage.sequence_storage_mut();
                if words.is_sorting_empty() {
                    words.update_header();
                }
            })
        };
    }
}

/// Restores the saved elements and discards any additions made by key callbacks.
/// A mutation raises ValueError after a completed sort; a failed key keeps its
/// own exception and the original element order.
///
/// # Safety
/// Both same-kind lists are independently rooted and distinct. The private
/// saved list came from the matching detach and cannot be observed elsewhere.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sort_restore(
    list: *const (),
    kind: u32,
    saved: *const (),
    completed: u32,
) {
    let modified = if kind == 2 {
        // SAFETY: the caller proves distinct handles and no reentrant access.
        unsafe {
            let current = &*list.cast::<List>();
            let modified = current.0.flags.get() & crate::SORTING_EMPTY == 0;
            swap_int_buffers(current, &*saved.cast::<List>());
            modified
        }
    } else {
        // SAFETY: the swap transfers all owners and headers without releasing
        // any value during access. Normal scope cleanup later drops the additions.
        unsafe {
            object(list.cast()).0.with_mut(|storage| {
                let current = storage.sequence_storage_mut();
                let modified = !current.is_sorting_empty();
                object(saved.cast())
                    .0
                    .with_mut(|storage| std::mem::swap(current, storage.sequence_storage_mut()));
                modified
            })
        }
    };
    if modified && completed != 0 {
        Error::new(Kind::ValueError, "list modified during sort").raise();
    }
}

/// Reorders materialized values by already evaluated scalar keys.
/// Key callbacks and their errors are handled by ordinary generated code before
/// this operation. No comparison calls user code or changes reference counts.
///
/// # Safety
/// Both pointers are rooted exact lists of equal length with the supplied kinds;
/// Kind 2 denotes List, all others a Sequence Object. Keys are ordered scalars or
/// immutable tuples whose fields have a compiler-proved total order. Object
/// keys are either exact POSIX paths or JSON views with a checked scalar domain.
/// Values own each element independently and cannot be accessed reentrantly.
/// When both pointers name one list, element_kind describes its storage. An
/// object list may supply exact string keys through its rooted element boxes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sort_by_keys(
    values: *const (),
    element_kind: u32,
    keys: *const (),
    key_kind: u32,
    reverse: u32,
) {
    if values == keys && (element_kind == WordKind::STR.raw() || element_kind == 4) {
        // SAFETY: the list roots the words through this permutation and
        // these types compare without user code. Integer rows use separate
        // list storage and cannot alias the outer sequence handle.
        unsafe {
            object(values.cast()).0.with_mut(|storage| {
                let words = match storage.sequence_mut() {
                    Ok(words) => words,
                    Err(error) => return error.raise(),
                };
                words.check_kind(key_kind);
                if element_kind == 4 {
                    stable_sort(&mut words.values, |&a, &b| {
                        let order = compare_rows(a, b);
                        if reverse == 0 { order } else { order.reverse() }
                    });
                } else {
                    sort_strings(
                        &mut words.values,
                        StringSort::Stable {
                            reverse: reverse != 0,
                        },
                    );
                }
            });
        }
        return;
    }
    if values == keys && element_kind == WordKind::OBJECT.raw() && key_kind == WordKind::STR.raw() {
        let mode = StringSort::Stable {
            reverse: reverse != 0,
        };
        // SAFETY: the list owns each comparison operand throughout the sort.
        // Exclude the list itself before borrowing any projected object's storage.
        let result = unsafe {
            object(values.cast()).0.with_mut(|storage| {
                let words = storage.sequence_mut()?;
                words.check_kind(element_kind);
                let bytes = |word: Word| {
                    if word == 0 || word == values as Word {
                        return None;
                    }
                    let text = object(word as *const Object)
                        .0
                        .with(super::boxed_values::exact_text_word)?;
                    Some((&*(text as *const Str)).as_bytes())
                };
                if words.values.iter().any(|&word| bytes(word).is_none()) {
                    return Err(Error::new(Kind::TypeError, "expected an exact str"));
                }
                sort_string_words(&mut words.values, mode, |word| {
                    bytes(word).expect("checked string payload")
                });
                Ok(())
            })
        };
        return super::exceptions::finish(result, ());
    }
    if key_kind == 6 {
        // SAFETY: the checked key list roots every tuple with this exact layout.
        let checked = unsafe {
            object(keys.cast())
                .0
                .with(|storage| super::values::check_priorities(&storage.sequence()?.values))
        };
        if let Err(error) = checked {
            return error.raise();
        }
    }
    let mut order = if key_kind == WordKind::OBJECT.raw() {
        // SAFETY: the list holds a single checked key type and roots every element.
        // Distinguish paths from JSON only once, before comparing any pair.
        let order = unsafe {
            object(keys.cast()).0.with(|storage| {
                let keys = storage.sequence()?;
                keys.check_kind(key_kind);
                if keys.values.first().is_some_and(|&key| {
                    object(key as *const Object)
                        .0
                        .with(|s| matches!(s, Storage::Path { .. } | Storage::PurePath(_)))
                }) {
                    return ordered_indices(keys.values.len(), reverse != 0, |i, j| {
                        super::paths::compare(keys.values[i], keys.values[j])
                    })
                    .ok_or_else(Error::allocation);
                }
                super::json::readonly::key_order(&keys.values, reverse != 0)
            })
        };
        match order {
            Ok(order) => order,
            Err(error) => return error.raise(),
        }
    } else {
        // SAFETY: both exact list owners remain rooted throughout this operation.
        let Some(order) = (unsafe { key_order(keys, key_kind, reverse != 0) }) else {
            super::exceptions::sequence_allocation_failed();
            return;
        };
        order
    };
    // SAFETY: all immutable key storage borrows have ended.
    unsafe { apply_order(values, element_kind, &mut order) };
}

/// Move element owners through a checked permutation without running user code.
///
/// # Safety
/// The list is rooted with this exact kind; order covers each element once.
unsafe fn apply_order(values: *const (), element_kind: u32, order: &mut [usize]) {
    if element_kind == 2 {
        // SAFETY: all immutable key access has ended; swaps transfer existing owners.
        unsafe {
            (&*values.cast::<List>())
                .0
                .with_mut(|values| permute(values, order))
        };
    } else {
        // SAFETY: no storage reference escapes and swaps never drop an owner.
        unsafe {
            object(values.cast()).0.with_mut(|storage| {
                if let Some(rows) = storage.sequence_storage_mut().rows_mut() {
                    match rows.reorder_shared(order) {
                        Ok(false) => permute_with(rows.len(), order, |a, b| rows.swap(a, b)),
                        Ok(true) => {}
                        Err(error) => error.raise(),
                    }
                } else {
                    let values = match storage.sequence_mut() {
                        Ok(words) => words,
                        Err(error) => return error.raise(),
                    };
                    values.check_kind(element_kind);
                    permute(&mut values.values, order);
                }
            })
        };
    }
}

/// Join validated UTF-8 string payloads in their original order.
pub(crate) fn join_utf8<'a>(
    separator: &str,
    content_bytes: Option<usize>,
    count: usize,
    parts: impl Iterator<Item = &'a str>,
) -> Option<Str> {
    let separators = separator.len().checked_mul(count.saturating_sub(1))?;
    let length = separators.checked_add(content_bytes?)?;
    if length > size_of::<Str>() {
        // Build long joins in the buffer that CompactString will take over.
        // Keep the common one-byte separator out of the variable-size copy.
        let mut result = String::new();
        result.try_reserve_exact(length).ok()?;
        for (index, part) in parts.enumerate() {
            if index != 0 {
                if let [byte] = separator.as_bytes() {
                    result.push(char::from(*byte));
                } else {
                    result.push_str(separator);
                }
            }
            result.push_str(part);
        }
        return Some(Str::from(result));
    }
    let mut result = Str::try_with_capacity(length).ok()?;
    for (index, part) in parts.enumerate() {
        if index != 0 {
            result.push_str(separator);
        }
        result.push_str(part);
    }
    Some(result)
}

/// Native inputs already have validated UTF-8 storage.
pub(super) fn join_native_parts<'a>(
    separator: &str,
    count: usize,
    parts: impl Iterator<Item = &'a str> + Clone,
) -> Option<Str> {
    let content_bytes = parts
        .clone()
        .try_fold(0usize, |length, part| length.checked_add(part.len()));
    join_utf8(separator, content_bytes, count, parts)
}

/// A constructed nonempty join is fresh, including one Latin-1 character.
pub(super) fn own_joined(text: Str) -> crate::Result<StrOwner> {
    if text.is_empty() {
        super::text::try_owned_string("")
    } else {
        StrOwner::try_new(text).map_err(|_| Error::memory_error())
    }
}

/// Joins an exact string sequence, retaining a single item without copying it.
///
/// # Safety
/// The separator and exact list[str] are rooted. No callback or mutation occurs
/// during the call; only an independent string owner escapes the storage borrow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_join(separator: *const Str, values: *const Object) -> *const Str {
    // SAFETY: immutable string contents remain rooted by the caller and list.
    unsafe {
        let separator = &*separator;
        object(values).0.with(|storage| {
            if let Some(joined) = storage
                .sequence_storage()
                .plan()
                .and_then(|plan| plan.join_ranges(separator))
            {
                return joined;
            }
            let values = match storage.sequence() {
                Ok(values) => values,
                Err(error) => return error.returning(std::ptr::null()),
            };
            values.check_kind(3);
            join_strings(separator, &values.values)
        })
    }
}

/// A list[object] retains a separate tagged owner per element. Read
/// strings without invoking __str__ on any element. CPython returns the
/// original object for a single exact string, but copies a str subclass.
///
/// # Safety
/// The caller roots the separator, list and erased element owners.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_join_objects(
    separator: *const Str,
    values: *const Object,
) -> *const Str {
    // SAFETY: all operations under the list borrow are non-reentrant.
    // Each projected word is used only while its element remains rooted.
    let result = unsafe {
        object(values).0.with(|storage| {
            let items = storage.sequence()?;
            items.check_kind(5);
            let n = items.values.len();
            let mut parts = SmallVec::<[StrOwner; 8]>::new();
            parts.try_reserve(n).map_err(|_| Error::memory_error())?;
            for (index, &boxed) in items.values.iter().enumerate() {
                let (kind, word) = super::boxed_values::concrete(WordKind::OBJECT, boxed);
                if kind == WordKind::STR {
                    let text = StrOwner::acquire_word(word);
                    if n == 1 {
                        return Ok(text);
                    }
                    parts.push(text);
                } else if kind.raw() == 10
                    && let Some(text) = super::string_enums::string_value(word)
                {
                    parts.push(text);
                } else {
                    let name = super::exceptions::word_type_name(kind, word);
                    // The diagnostic truncates the UTF-8 name at 80 bytes.
                    let name = &name[..name.floor_char_boundary(80)];
                    return Err(Error::new(
                        Kind::TypeError,
                        compact_str::format_compact!(
                            "sequence item {index}: expected str instance, {name} found"
                        ),
                    ));
                }
            }
            let text = join_native_parts(&*separator, n, parts.iter().map(|s| s.as_str()))
                .ok_or_else(Error::memory_error)?;
            own_joined(text)
        })
    };
    super::finish(result.map(StrOwner::into_raw), std::ptr::null())
}

/// # Safety
/// The separator and every field of the tuple are rooted exact strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_join_tuple(
    separator: *const Str,
    tuple: *const usize,
) -> *const Str {
    // SAFETY: the descriptor gives the extent of the immutable string fields.
    unsafe {
        let n = super::records::descriptor(tuple).length;
        join_strings(&*separator, std::slice::from_raw_parts(tuple, n))
    }
}

/// # Safety
/// All words refer to strings that live for at least as long as the slice.
#[inline]
unsafe fn join_strings(separator: &Str, words: &[usize]) -> *const Str {
    if let &[word] = words {
        let value = word as *const Str;
        // SAFETY: the sole input is rooted; the caller takes an independent owner.
        unsafe { StrOwner::increment_strong_count(value) };
        return value;
    }
    let parts = words.iter().map(|&word| {
        // SAFETY: the container roots each of its string fields.
        unsafe { (&*(word as *const Str)).as_str() }
    });
    let Some(result) = join_native_parts(separator, parts.len(), parts) else {
        return Error::memory_error().returning(std::ptr::null());
    };
    super::finish(own_joined(result).map(StrOwner::into_raw), std::ptr::null())
}

/// Parse a decimal format width or field index using Python's Unicode decimal digits.
pub(crate) fn format_index(name: &str) -> crate::Result<Option<usize>> {
    let mut tail = name;
    let value = crate::format_grammar::decimal(&mut tail)
        .map_err(|message| Error::new(Kind::ValueError, message))?;
    Ok(tail.is_empty().then_some(value.unwrap_or(0)))
}

/// Both keyword-only formatters have an empty tuple of positional arguments.
pub(super) fn check_keyword_field(name: &str) -> crate::Result<()> {
    if let Some(index) = format_index(name)? {
        return Err(Error::new(
            Kind::IndexError,
            compact_str::format_compact!(
                "Replacement index {index} out of range for positional args tuple"
            ),
        ));
    }
    Ok(())
}

enum FormatValue<'a> {
    Absent,
    Boolean(bool),
    Float(f64),
    Text(&'a str),
    Integer(std::mem::ManuallyDrop<crate::Int>),
    StrEnum(usize),
    Sequence(WordKind, usize),
    Element(&'a super::OwnedWord),
}

impl<'a> FormatValue<'a> {
    /// Keep the selected value alive while expanding a nested specification.
    /// The list can lose its last reference to the item during that expansion.
    fn select(&self, field: &str, mut pos: usize) -> crate::Result<super::OwnedWord> {
        use crate::format_grammar::{self, Key};
        let unsupported = || {
            Error::new(
                Kind::ValueError,
                "Imre dynamic str.format supports plain names and one sequence index",
            )
        };
        let Some((false, key)) = format_grammar::field(field, &mut pos)
            .map_err(|message| Error::new(Kind::ValueError, message))?
        else {
            return Err(unsupported());
        };
        let Self::Sequence(kind, word) = *self else {
            return Err(unsupported());
        };
        let name = if kind.raw() == 6 { "tuple" } else { "list" };
        let Key::Integer(index) = key else {
            return Err(Error::new(
                Kind::TypeError,
                format!("{name} indices must be integers or slices, not str"),
            ));
        };
        let len = super::boxed_values::length(kind, word)?.ok_or_else(unsupported)?;
        if index >= len {
            return Err(Error::new(
                Kind::IndexError,
                format!("{name} index out of range"),
            ));
        }
        if pos != field.len() {
            return Err(unsupported());
        }
        // SAFETY: a Sequence comes only from a compiler-checked list or
        // plain tuple. Its owner is rooted by the call. No callback can
        // occur between the length check, element read and acquisition.
        unsafe {
            let (kind, word) = super::boxed_values::sequence_item(kind, word, index)?;
            Ok(kind.acquire(word))
        }
    }

    fn selected(item: &'a super::OwnedWord) -> Self {
        let word = item.word;
        // SAFETY: the temporary owns a concrete slot for the entire
        // lifetime of this value, including the integer or string borrow.
        unsafe {
            match item.kind.raw() {
                0 => Self::Absent,
                1 => Self::Boolean(word != 0),
                2 => Self::Integer(crate::Int::borrow(word)),
                3 => Self::Text((&*(word as *const Str)).as_str()),
                7 => Self::Float(f64::from_bits(word as u64)),
                10 => Self::StrEnum(word),
                _ => Self::Element(item),
            }
        }
    }

    /// Convert before expanding a nested spec. Only !r and !a quote strings.
    fn write(&self, repr: bool, out: &mut Str) -> crate::Result<()> {
        match self {
            Self::Absent => out.push_str("None"),
            Self::Boolean(value) => out.push_str(if *value { "True" } else { "False" }),
            Self::Float(value) => out.push_str(&crate::floats::render(*value)),
            Self::Text(text) if repr => {
                super::exceptions::write_string_repr(text, out).map_err(|_| Error::allocation())?;
            }
            Self::Text(text) => out.push_str(text),
            Self::StrEnum(tag) => {
                let mut text = String::new();
                let mut writer = super::values::ReprWriter(&mut text);
                if repr {
                    super::string_enums::write_repr(&mut writer, *tag)
                } else {
                    super::string_enums::write_display(&mut writer, *tag)
                }
                .map_err(|_| Error::allocation())?;
                out.push_str(&text);
            }
            Self::Integer(value) => out.push_str(&crate::integer_text::decimal_string(value)?),
            Self::Element(item) => {
                let text = super::boxed_values::word_text(item.kind, item.word, repr)
                    .map_err(|_| Error::allocation())?;
                out.push_str(text.as_str());
            }
            Self::Sequence(kind, word) => {
                // The caller roots a checked list or tuple. Both
                // conversion flags and the default use its structural repr.
                let text = super::boxed_values::word_repr(*kind, *word)
                    .map_err(|_| Error::allocation())?;
                out.push_str(&text);
            }
        }
        Ok(())
    }

    fn with_spec(&self, spec: &str, out: &mut Str) -> crate::Result<()> {
        use super::scalar_format as scalar;
        if spec.is_empty() {
            return self.write(false, out);
        }
        match self {
            Self::Element(item) => {
                // SAFETY: the selected item owns the word through this diagnostic.
                let name = unsafe { super::exceptions::word_type_name(item.kind, item.word) };
                scalar::check_object_spec(spec, &name)?;
            }
            Self::Absent => scalar::check_object_spec(spec, "NoneType")?,
            Self::Sequence(kind, _) => {
                scalar::check_object_spec(spec, if kind.raw() == 6 { "tuple" } else { "list" })?
            }
            Self::Boolean(value) => out.push_str(&scalar::integer_field(
                spec,
                crate::Int::from(i64::from(*value)),
                "bool",
            )?),
            Self::Integer(value) => {
                out.push_str(&scalar::integer_field(spec, (**value).clone(), "int")?)
            }
            Self::Float(value) => out.push_str(&scalar::float_field(spec, *value, "float")?),
            Self::Text(text) => {
                let (field, precision) = scalar::string_field(spec, true, "str")?;
                match scalar::utf8_field(text, &field, precision)? {
                    Some(value) => out.push_str(&value),
                    None => out.push_str(text),
                }
            }
            Self::StrEnum(_) => {
                let mut text = Str::default();
                self.write(false, &mut text)?;
                FormatValue::Text(&text).with_spec(spec, out)?;
            }
        }
        Ok(())
    }
}

/// Substitutes named fields in encounter order. A missing field can raise
/// before a malformed brace later in the same template.
fn format_named<'a>(
    template: &str,
    field: impl Fn(&str) -> Option<FormatValue<'a>>,
) -> crate::Result<Str> {
    format_level(template, &field, 2)
}

fn format_level<'a>(
    template: &str,
    field: &impl Fn(&str) -> Option<FormatValue<'a>>,
    remaining: u8,
) -> crate::Result<Str> {
    if remaining == 0 {
        return Err(Error::new(
            Kind::ValueError,
            "Max string recursion exceeded",
        ));
    }
    // A long template can consist entirely of fields with empty replacements.
    let mut result = Str::default();
    let mut pos = 0;
    while let Some(row) = crate::format_grammar::markup(template, &mut pos)
        .map_err(|message| Error::new(Kind::ValueError, message))?
    {
        result.push_str(&template[row.literal]);
        let Some(span) = row.field else {
            continue;
        };
        let field_name = &template[span];
        let name = field_name.split(['.', '[']).next().unwrap();
        check_keyword_field(name)?;
        let source = field(name).ok_or_else(|| Error::string_key(Str::new(name)))?;
        let owner;
        let text = if name.len() == field_name.len() {
            source
        } else {
            owner = source.select(field_name, name.len())?;
            FormatValue::selected(&owner)
        };
        let conversion = row.conversion.map(|span| &template[span]);
        let mut converted = Str::default();
        if let Some(flag) = conversion {
            if !matches!(flag, "s" | "r" | "a") {
                let ch = flag.chars().next().unwrap();
                let label = if ch.is_ascii_graphic() {
                    ch.to_string()
                } else {
                    format!("\\x{:x}", u32::from(ch))
                };
                return Err(Error::new(
                    Kind::ValueError,
                    format!("Unknown conversion specifier {label}"),
                ));
            }
            text.write(flag != "s", &mut converted)?;
            if flag == "a" {
                converted = super::text::ascii_escape(&converted)?.into();
            }
        }
        let raw = row.spec.map_or("", |span| &template[span]);
        let expanded;
        let spec = if raw.contains(['{', '}']) {
            expanded = format_level(raw, field, remaining - 1)?;
            expanded.as_str()
        } else {
            raw
        };
        if conversion.is_some() {
            FormatValue::Text(&converted).with_spec(spec, &mut result)?;
        } else {
            text.with_spec(spec, &mut result)?;
        }
    }
    Ok(result)
}

/// # Safety
/// The template and each of the `count` pairs of immutable name and value
/// handles are rooted until return. The result has its own string owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_format(
    template: *const Str,
    fields: *const [*const Str; 2],
    count: Word,
) -> *const Str {
    let count = crate::usize_of(count);
    // SAFETY: the compiler supplies one stack slot per rooted argument pair.
    let (template, fields) = unsafe { (&*template, std::slice::from_raw_parts(fields, count)) };
    let formatted = format_named(template, |name| {
        fields.iter().find_map(|&[key, value]| {
            // SAFETY: the operands stay immutable and rooted until formatting ends.
            unsafe { ((&*key).as_str() == name).then(|| FormatValue::Text((&*value).as_str())) }
        })
    });
    super::finish(
        formatted.map(|text| StrOwner::into_raw(StrOwner::new(text))),
        std::ptr::null(),
    )
}

/// Format named fields without converting unused or not-yet-selected integers.
///
/// # Safety
/// The caller roots the template and every (name, word, representation) triple
/// while the formatter borrows each matching field.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_format_fields(
    template: *const Str,
    fields: *const [Word; 3],
    count: Word,
) -> *const Str {
    let count = crate::usize_of(count);
    // SAFETY: the compiler creates one triple per evaluated keyword argument.
    let (template, fields) = unsafe { (&*template, std::slice::from_raw_parts(fields, count)) };
    let result = format_named(template, |name| {
        fields.iter().find_map(|&[key, value, kind]| {
            // SAFETY: the compiler checked every member and roots the operands
            // for this call. Only a selected value is inspected or formatted.
            unsafe {
                ((&*(key as *const Str)).as_str() == name).then(|| {
                    // Project nullable owners before inspecting a tagged union.
                    // In particular, an absent string must never be dereferenced.
                    let (kind, value) =
                        super::boxed_values::concrete(WordKind::new(kind as u32), value);
                    match kind.raw() {
                        0 => FormatValue::Absent,
                        1 => FormatValue::Boolean(value != 0),
                        2 => FormatValue::Integer(crate::Int::borrow(value)),
                        3 => FormatValue::Text((&*(value as *const Str)).as_str()),
                        4..=6 => FormatValue::Sequence(kind, value),
                        7 => FormatValue::Float(f64::from_bits(value as u64)),
                        10 => FormatValue::StrEnum(value),
                        _ => unreachable!("invalid string-format field type"),
                    }
                })
            }
        })
    });
    // Preserve a nested conversion failure, such as the decimal digit limit.
    if super::exceptions::imre_error_pending() != 0 {
        return std::ptr::null();
    }
    super::finish(result.and_then(crate::checked_owned_str), std::ptr::null())
}

/// # Safety
/// All three handles are rooted immutable UTF-8 strings. Empty matches occur at
/// Unicode scalar boundaries, including both ends, exactly as Python str.replace.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_replace(
    value: *const Str,
    old: *const Str,
    new: *const Str,
) -> *const Str {
    // SAFETY: the three rooted string allocations have the required lifetime.
    unsafe { replace_string(value, old, new, usize::MAX) }
}

/// # Safety
/// The caller roots all three immutable strings and the tagged integer count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_replace_count(
    value: *const Str,
    old: *const Str,
    new: *const Str,
    count: Word,
) -> *const Str {
    // SAFETY: the tagged integer stays rooted during conversion.
    let count = unsafe { crate::Int::borrow(count) };
    let Some(count) = crate::signed_index(&count) else {
        Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C ssize_t",
        )
        .raise();
        return std::ptr::null();
    };
    // SAFETY: the three string operands remain rooted for the call.
    unsafe {
        replace_string(
            value,
            old,
            new,
            usize::try_from(count).unwrap_or(usize::MAX),
        )
    }
}

/// The raw receiver keeps the provenance of the allocation containing its strong count.
unsafe fn replace_string(
    value: *const Str,
    old: *const Str,
    new: *const Str,
    limit: usize,
) -> *const Str {
    // SAFETY: all input strings stay rooted until replacement completes.
    let (text, old, new) = unsafe { (&*value, &*old, &*new) };
    let Some(result) = replace_text(text, old, new, limit) else {
        // SAFETY: transfer one additional strong count from the original allocation.
        unsafe { StrOwner::increment_strong_count(value) };
        return value;
    };
    match result.and_then(crate::checked_owned_str) {
        Ok(result) => result,
        Err(_) => {
            super::exceptions::sequence_allocation_failed();
            std::ptr::null()
        }
    }
}

/// Return None when the caller can keep the original string.
fn replace_text(value: &str, old: &str, new: &str, limit: usize) -> Option<crate::Result<Str>> {
    if limit == 0 || old == new {
        return None;
    }
    // A one-byte UTF-8 pattern is ASCII, so every match is a character boundary.
    if let [byte] = *old.as_bytes() {
        let mut matches = memchr::memchr_iter(byte, value.as_bytes());
        let first = matches.next()?;
        Some(if limit < value.len() - first {
            replace_matches(value, 1, new, first, matches.take(limit - 1))
        } else if let [to] = *new.as_bytes() {
            replace_byte(value, first, byte, to)
        } else {
            // Without take(), count() can use memchr's vectorized counter.
            replace_matches(value, 1, new, first, matches)
        })
    } else {
        let mut matches = value.match_indices(old).take(limit).map(|(i, _)| i);
        let first = matches.next()?;
        Some(replace_matches(value, old.len(), new, first, matches))
    }
}

fn replace_byte(value: &str, first: usize, from: u8, to: u8) -> crate::Result<Str> {
    assert!(from.is_ascii() && to.is_ascii());
    let mut result = Str::try_new(value).map_err(|_| Error::memory_error())?;
    // SAFETY: Replacing ASCII with ASCII preserves UTF-8.
    let bytes = unsafe { result.as_mut_str().as_bytes_mut() };
    // Unconditional stores let LLVM replace a vector of bytes at a time.
    for byte in &mut bytes[first..] {
        *byte = if *byte == from { to } else { *byte };
    }
    Ok(result)
}

// Keep construction off the no-match path.
#[inline(never)]
fn replace_matches(
    value: &str,
    width: usize,
    new: &str,
    first: usize,
    matches: impl Iterator<Item = usize> + Clone,
) -> crate::Result<Str> {
    let len = if width == new.len() {
        value.len()
    } else {
        let count = 1 + matches.clone().count();
        let retained = value.len() - count * width;
        new.len()
            .checked_mul(count)
            .and_then(|extra| retained.checked_add(extra))
            .ok_or_else(Error::memory_error)?
    };
    let mut result = crate::try_str_buffer(len).ok_or_else(Error::memory_error)?;
    // SAFETY: Fill the fresh allocation in order with complete UTF-8 fragments.
    // A full inline string overwrites its length tag with its final UTF-8 byte.
    let mut remaining = &mut (unsafe { result.spare_capacity_mut() })[..len];
    let mut copied = 0;
    for index in std::iter::once(first).chain(matches) {
        for part in [&value[copied..index], new] {
            let (out, rest) = remaining.split_at_mut(part.len());
            out.write_copy_of_slice(part.as_bytes());
            remaining = rest;
        }
        copied = index + width;
    }
    // Slice as str so the final fragment also starts at a UTF-8 boundary.
    let suffix = &value[copied..];
    remaining.write_copy_of_slice(suffix.as_bytes());
    // SAFETY: All len bytes are initialized and each fragment is valid UTF-8.
    unsafe { result.set_len(len) };
    Ok(result)
}

/// Formats a binary64 value with correctly rounded fixed decimal precision.
/// Percent scaling is binary64 multiplication, before rounding. Rust's fixed
/// formatter uses ties-to-even; Python's lowercase nonfinite spellings are explicit.
#[unsafe(no_mangle)]
pub extern "C" fn imre_float_format(value: f64, precision: u32, flags: u32) -> *const Str {
    if precision > 1000 {
        fail("SystemError", "unchecked float format precision");
    }
    // The low bit selects percentages. A zero high byte keeps the default sign.
    match format_fixed_float(value, precision, flags & 1 != 0, (flags >> 8) as u8)
        .and_then(|text| StrOwner::try_new(text).map_err(|_| Error::allocation()))
    {
        Ok(owner) => StrOwner::into_raw(owner),
        Err(error) => {
            error.raise();
            std::ptr::null()
        }
    }
}

/// Reserve each float-format chunk before appending so allocation failure stays recoverable.
struct FloatText(Str);

impl fmt::Write for FloatText {
    /// Append a formatting chunk only after its UTF-8 bytes fit in the output buffer.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.try_reserve(text.len()).map_err(|_| fmt::Error)?;
        self.0.push_str(text);
        Ok(())
    }
}

/// Render a fixed-point or percentage field after its precision and sign have been checked.
pub(crate) fn format_fixed_float(
    value: f64,
    precision: u32,
    percent: bool,
    positive_sign: u8,
) -> crate::Result<Str> {
    let value = if percent { value * 100.0 } else { value };
    let mut result = if value.is_nan() {
        Str::from("nan")
    } else if value.is_infinite() {
        Str::from(if value.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        })
    } else {
        let precision = precision as usize;
        let mut text = FloatText(Str::default());
        write!(text, "{value:.precision$}").map_err(|_| Error::allocation())?;
        text.0
    };
    let prefix = positive_sign != 0 && !result.starts_with('-');
    result
        .try_reserve(usize::from(prefix) + usize::from(percent))
        .map_err(|_| Error::allocation())?;
    if prefix {
        result.insert(0, char::from(positive_sign));
    }
    if percent {
        result.push('%');
    }
    Ok(result)
}

pub(super) fn check_interrupt() -> Result<(), Error> {
    if crate::signals::take_interrupt() {
        Err(Error::without_args(Kind::KeyboardInterrupt))
    } else {
        Ok(())
    }
}

/// Slow edge of a typed loop's pending-signal check. Worker threads leave the
/// main thread's SIGINT pending and continue without raising an exception.
#[unsafe(no_mangle)]
pub extern "C" fn imre_typed_interrupt() -> bool {
    if let Err(error) = check_interrupt() {
        error.raise();
        true
    } else {
        false
    }
}

/// Suspend the current native thread, rounding a positive timeout up to nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn imre_time_sleep(seconds: f64) {
    // Only the sleep itself runs without the interpreter lock: signal
    // dispatch between attempts may run Python handlers.
    let result = super::time::sleep_float_ns(seconds).and_then(|nanos| {
        super::time::sleep_with(nanos, check_interrupt, |when| {
            Ok(super::threads::allow_threads(|| {
                super::time::sleep_once(when)
            }))
        })
    });
    if let Err(error) = result {
        error.raise();
    }
}

/// Seconds since the Unix epoch, including the subsecond fraction.
#[unsafe(no_mangle)]
pub extern "C" fn imre_wall_time() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_secs_f64(),
        Err(before) => -before.duration().as_secs_f64(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_runs_keep_equal_keys_in_order_on_both_sides_of_the_cutoff() {
        for len in 0..=9 {
            for mut bits in 0..3_usize.pow(len as u32) {
                let keys: Vec<_> = (0..len)
                    .map(|_| {
                        let key = bits % 3;
                        bits /= 3;
                        key
                    })
                    .collect();
                for reverse in [false, true] {
                    let mut actual: Vec<_> = (0..len).collect();
                    let mut expected = actual.clone();
                    let compare = |&a: &usize, &b: &usize| {
                        if reverse {
                            keys[b].cmp(&keys[a])
                        } else {
                            keys[a].cmp(&keys[b])
                        }
                    };
                    expected.sort_by(compare);
                    stable_sort(&mut actual, compare);
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn permutation_growth_is_fallible_and_many_equal_keys_keep_their_positions() {
        assert!(ordered_indices(usize::MAX, false, |a, b| a.cmp(&b)).is_none());
        let keys: Vec<_> = (0..257).map(|index| index * 37 % 13).collect();
        for reverse in [false, true] {
            let mut expected: Vec<_> = (0..keys.len()).collect();
            expected.sort_by(|&left, &right| {
                let order = keys[left].cmp(&keys[right]);
                if reverse { order.reverse() } else { order }
            });
            let actual =
                ordered_indices(keys.len(), reverse, |a, b| keys[a].cmp(&keys[b])).unwrap();
            assert_eq!(actual.as_slice(), expected);
        }
    }

    #[test]
    fn near_sorted_and_disordered_suffixes_keep_stable_indices() {
        for disorder in [1, 8, 64, 256] {
            let mut keys: Vec<_> = (0..512).map(|i| i / 3).collect();
            keys.swap(2, 6);
            keys[512 - disorder..].reverse();
            for reverse in [false, true] {
                if reverse {
                    keys.reverse();
                }
                let mut expected: Vec<_> = (0..keys.len()).collect();
                expected.sort_by(|&a, &b| {
                    if reverse {
                        keys[b].cmp(&keys[a])
                    } else {
                        keys[a].cmp(&keys[b])
                    }
                });
                let actual =
                    ordered_indices(keys.len(), reverse, |a, b| keys[a].cmp(&keys[b])).unwrap();
                assert_eq!(actual.as_slice(), expected);
            }
        }
    }

    #[test]
    fn distinct_word_sort_handles_run_boundaries() {
        for runs in 1..=10 {
            for length in [0, 1, 7, 8, 31, 129] {
                let mut words: Vec<_> = (0..runs)
                    .flat_map(|start| (start..length).step_by(runs))
                    .collect();
                super::sort_distinct_words(&mut words, Word::cmp);
                assert!(words.into_iter().eq(0..length));
            }
        }
    }

    #[test]
    fn selected_text_survives_list_mutation_in_a_nested_spec() {
        let value = StrOwner::new(Str::from("雪"));
        // SAFETY: each sequence has a rooted owner until the formatter
        // returns. A nested field clears the only reference in the list.
        unsafe {
            for (size, succeeds) in [("3", true), ("?", false)] {
                let seq = super::super::imre_seq_new(3);
                super::super::imre_seq_append(seq, StrOwner::as_ptr(&value) as usize, 3);
                let result = format_named("{row[٠]:>{size}}", |name| match name {
                    "row" => Some(FormatValue::Sequence(WordKind::new(5), seq as usize)),
                    "size" => {
                        super::super::imre_seq_clear(seq);
                        assert_eq!(StrOwner::strong_count(&value), 2);
                        Some(FormatValue::Text(size))
                    }
                    _ => None,
                });
                if succeeds {
                    assert_eq!(result.ok().as_deref(), Some("  雪"));
                } else {
                    assert!(result.is_err());
                }
                assert_eq!(StrOwner::strong_count(&value), 1);
                super::super::imre_object_release(seq);
            }
        }
    }

    #[test]
    fn empty_named_fields_do_not_reserve_the_template_length() {
        let template = "{x}".repeat(20_000) + "{y}";
        let result = format_named(&template, |name| match name {
            "x" => Some(FormatValue::Text("")),
            "y" => Some(FormatValue::Text("雪")),
            _ => None,
        })
        .unwrap_or_else(|_| panic!("valid named fields"));
        assert_eq!(result.as_str(), "雪");
        assert!(!result.is_heap_allocated());
    }

    #[test]
    fn stable_permutations_preserve_ties_in_both_directions() {
        let keys = [2, 1, 2, 1, 0];
        for (reverse, expected) in [(false, [4, 1, 3, 0, 2]), (true, [0, 2, 1, 3, 4])] {
            let mut order =
                ordered_indices(keys.len(), reverse, |a, b| keys[a].cmp(&keys[b])).unwrap();
            let mut values = [0, 1, 2, 3, 4];
            permute(&mut values, &mut order);
            assert_eq!(values, expected);
        }
    }

    #[test]
    fn short_sorts_keep_the_permutation_inline() {
        for length in 0..=4 {
            let mut order = ordered_indices(length, true, |left, right| left.cmp(&right)).unwrap();
            assert!(!order.spilled());
            let mut values: Vec<_> = (0..length).collect();
            permute(&mut values, &mut order);
            assert!(values.into_iter().eq((0..length).rev()));
        }
    }

    #[test]
    fn direct_string_sorts_preserve_equal_owners_in_both_directions() {
        let texts = ["é", "", "é", "z", ""].map(|s| StrOwner::new(Str::from(s)));
        for (reverse, order) in [(0, [1, 4, 3, 0, 2]), (1, [0, 2, 3, 1, 4])] {
            // SAFETY: the list and its string owners stay rooted throughout the sort.
            unsafe {
                let list = crate::ObjectOwner::from_raw(super::super::imre_seq_new(3));
                let pointer = crate::ObjectOwner::as_ptr(&list);
                for text in &texts {
                    super::super::imre_seq_append(pointer, StrOwner::as_ptr(text) as Word, 3);
                }
                imre_sort_by_keys(pointer.cast(), 3, pointer.cast(), 3, reverse);
                list.0.with(|storage| {
                    assert_eq!(
                        storage
                            .sequence()
                            .ok()
                            .expect("fixture sequence")
                            .values
                            .as_slice(),
                        order.map(|i| StrOwner::as_ptr(&texts[i]) as Word),
                    );
                });
            }
            assert!(texts.iter().all(|text| StrOwner::strong_count(text) == 1));
        }
    }

    #[test]
    fn sorting_shared_prefixes_uses_unicode_byte_order_and_stable_ties() {
        for (prefix, count) in [("", 96), ("a-long-directory-name/", 1025)] {
            let keys: Vec<_> = (0..count)
                .map(|i| StrOwner::new(Str::from(format!("{prefix}{}", ["é", "è", "ê"][i % 3]))))
                .collect();
            for reverse in [false, true] {
                let mut expected: Vec<_> = keys.iter().collect();
                expected.sort_by(|a, b| if reverse { b.cmp(a) } else { a.cmp(b) });
                let mut words: Vec<_> = keys.iter().map(|s| StrOwner::as_ptr(s) as Word).collect();
                // SAFETY: keys owns each immutable string until the comparison finishes.
                unsafe { sort_strings(&mut words, StringSort::Stable { reverse }) };
                assert!(
                    expected
                        .into_iter()
                        .map(|s| StrOwner::as_ptr(s) as Word)
                        .eq(words)
                );
            }
        }
    }

    #[test]
    fn failed_key_restores_owners_and_drops_temporary_additions() {
        let original = StrOwner::new(Str::from("original"));
        let addition = StrOwner::new(Str::from("addition"));
        // SAFETY: both strings and both distinct list handles stay rooted. The
        // saved list is released exactly once after restoration.
        unsafe {
            let list = crate::ObjectOwner::from_raw(super::super::imre_seq_new(3));
            let alias = crate::ObjectOwner::clone(&list);
            let target = crate::ObjectOwner::as_ptr(&list);
            super::super::imre_seq_append(target, StrOwner::as_ptr(&original) as Word, 3);
            let saved =
                crate::ObjectOwner::from_raw(imre_sort_detach(target.cast(), 3).cast::<Object>());
            assert!(alias.0.with(|storage| {
                storage
                    .sequence()
                    .ok()
                    .expect("fixture sequence")
                    .values
                    .is_empty()
            }));
            assert_eq!(StrOwner::strong_count(&original), 2);
            super::super::imre_seq_append(target, StrOwner::as_ptr(&addition) as Word, 3);
            imre_sort_restore(
                target.cast(),
                3,
                crate::ObjectOwner::as_ptr(&saved).cast(),
                0,
            );
            assert_eq!(
                alias
                    .0
                    .with(|storage| storage.sequence().ok().expect("fixture sequence").values[0]),
                StrOwner::as_ptr(&original) as Word,
            );
            drop(saved);
            assert_eq!(StrOwner::strong_count(&addition), 1);
            assert_eq!(StrOwner::strong_count(&original), 2);
        }
        assert_eq!(StrOwner::strong_count(&original), 1);
    }

    #[test]
    fn speculative_range_capacity_does_not_mark_integer_sort_as_modified() {
        // SAFETY: the buffers are distinct; the range words encode 0, 8, and 1.
        unsafe {
            let target = crate::new_list(vec![crate::Int(5)]);
            let saved = imre_sort_detach(target.cast(), 2);
            crate::imre_list_reserve_range(target, 1, 17, 3, 1);
            assert_ne!((*target).0.flags.get() & crate::SORTING_EMPTY, 0);
            imre_sort_restore(target.cast(), 2, saved, 1);
            crate::imre_list_release(saved.cast());
            assert_eq!((*target).0.with(|values| values[0].0), 5);
            crate::imre_list_release(target);
        }
    }

    #[test]
    fn sorting_keeps_generic_element_owners_and_supports_aliased_integer_keys() {
        let texts = ["third", "first", "second"].map(|text| StrOwner::new(Str::from(text)));
        // SAFETY: every raw argument is rooted here; returned list handles each
        // transfer one reference, released after inspecting their owned elements.
        unsafe {
            let values = super::super::imre_seq_new(3);
            let keys = crate::imre_list_new();
            for (text, key) in texts.iter().zip([3, 1, 2]) {
                super::super::imre_seq_append(values, StrOwner::as_ptr(text) as Word, 3);
                crate::imre_list_append(keys, crate::Int::small(key).unwrap().0);
            }
            imre_sort_by_keys(values.cast(), 3, keys.cast(), 2, 0);
            for (index, expected) in ["first", "second", "third"].iter().enumerate() {
                let text = StrOwner::from_raw(
                    super::super::imre_seq_get_index(values, index) as *const Str
                );
                assert_eq!(text.as_str(), *expected);
            }
            assert!(texts.iter().all(|text| StrOwner::strong_count(text) == 2));
            imre_sort_by_keys(keys.cast(), 2, keys.cast(), 2, 0);
            for index in 0..3 {
                let value = crate::Int(crate::imre_list_get_index(keys, index));
                assert_eq!(value.as_small(), Some(index as i64 + 1));
            }
            super::super::imre_object_release(values);
            crate::imre_list_release(keys);
        }
        assert!(texts.iter().all(|text| StrOwner::strong_count(text) == 1));
    }

    #[test]
    fn joining_and_replacement_preserve_unicode_and_empty_matches() {
        let separator = StrOwner::new(Str::from("·"));
        let old = StrOwner::new(Str::from(""));
        let new = StrOwner::new(Str::from("/"));
        let texts = ["α", "", "🙂"].map(|text| StrOwner::new(Str::from(text)));
        // SAFETY: inputs stay rooted until both fresh returned owners are dropped.
        unsafe {
            let values = super::super::imre_seq_new(3);
            for text in &texts {
                super::super::imre_seq_append(values, StrOwner::as_ptr(text) as Word, 3);
            }
            let joined = StrOwner::from_raw(imre_str_join(StrOwner::as_ptr(&separator), values));
            assert_eq!(joined.as_str(), "α··🙂");
            let replaced = StrOwner::from_raw(imre_str_replace(
                StrOwner::as_ptr(&joined),
                StrOwner::as_ptr(&old),
                StrOwner::as_ptr(&new),
            ));
            assert_eq!(replaced.as_str(), "/α/·/·/🙂/");
            super::super::imre_object_release(values);
        }
        assert!(texts.iter().all(|text| StrOwner::strong_count(text) == 1));
    }

    #[test]
    fn unchanged_replacements_return_an_owner_of_the_source() {
        let value = StrOwner::new(Str::from("word".repeat(1024)));
        for (old, new) in [("?", "!"), ("absent", "!"), ("word", "word"), ("", "")] {
            let old = StrOwner::new(Str::from(old));
            let new = StrOwner::new(Str::from(new));
            // SAFETY: the three inputs stay rooted, and the result transfers an owner.
            let result = unsafe {
                StrOwner::from_raw(imre_str_replace(
                    StrOwner::as_ptr(&value),
                    StrOwner::as_ptr(&old),
                    StrOwner::as_ptr(&new),
                ))
            };
            assert!(StrOwner::ptr_eq(&result, &value));
        }
    }

    #[test]
    fn single_item_join_keeps_an_owner_after_the_input_list_is_released() {
        let separator = StrOwner::new(Str::from("unused separator"));
        let text = StrOwner::new(Str::from("an independently owned λ🙂 string"));
        // SAFETY: the list retains text; joining transfers a second string owner.
        unsafe {
            let values = super::super::imre_seq_new(3);
            super::super::imre_seq_append(values, StrOwner::as_ptr(&text) as Word, 3);
            let joined = StrOwner::from_raw(imre_str_join(StrOwner::as_ptr(&separator), values));
            assert!(StrOwner::ptr_eq(&text, &joined));
            super::super::imre_object_release(values);
            drop(text);
            assert_eq!(StrOwner::strong_count(&joined), 1);
            assert_eq!(joined.as_str(), "an independently owned λ🙂 string");
        }
    }

    #[test]
    fn fixed_float_formats_preserve_rounding_sign_and_nonfinite_spelling() {
        let plus = u32::from(b'+') << 8;
        let space = u32::from(b' ') << 8;
        for (value, precision, flags, expected) in [
            (1.25, 1, 0, "1.2"),
            (2.675, 2, 0, "2.67"),
            (-0.0, 2, 0, "-0.00"),
            (0.125, 0, 1, "12%"),
            (f64::INFINITY, 3, 1, "inf%"),
            (f64::NEG_INFINITY, 0, 0, "-inf"),
            (-f64::NAN, 2, 0, "nan"),
            (-f64::NAN, 2, plus | 1, "+nan%"),
            (0.0, 2, space, " 0.00"),
            (-0.0, 2, plus | 1, "-0.00%"),
        ] {
            // SAFETY: the formatter transfers exactly one fresh string owner.
            let actual = unsafe { StrOwner::from_raw(imre_float_format(value, precision, flags)) };
            assert_eq!(actual.as_str(), expected);
        }
    }
}
