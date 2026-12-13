//! Single-probe arithmetic on exact integer dictionary values.
use super::*;
use crate::Word;

/// Return the new stored word and transfer any displaced integer to the caller.
unsafe fn update<K: ScalarKey>(
    table: &mut Table<K, Word>,
    word: Word,
    default: Option<Word>,
    right: &Int,
    operation: u32,
) -> Result<(Word, Option<Int>), Error> {
    // SAFETY: the native caller roots this key with the table's concrete kind.
    let key = unsafe { K::borrow(word) };
    let (hash, position) = table.locate(&key)?;
    let old = position.map(|i| table.entries[i].as_ref().unwrap().value);
    let Some(left) = old.or(default) else {
        // SAFETY: the exact key stays rooted while the exception acquires it.
        return Err(Error::key(unsafe { WordKind::new(K::KIND).acquire(word) }));
    };
    // SAFETY: the table owns the previous integer and the caller roots the default.
    let left = unsafe { Int::borrow(left) };
    let sum = crate::integer_binary(&left, right, operation)?;
    if let Some(i) = position {
        table.entries[i].as_mut().unwrap().value = sum.0;
    } else {
        table.insert_absent(hash, (*key).clone(), sum.0)?;
    }
    Ok((sum.into_raw(), old.map(Int)))
}

unsafe fn accumulate(
    value: *const Object,
    key: Word,
    default: Option<Word>,
    right: Word,
    operation: u32,
) {
    // SAFETY: all arguments stay rooted and exact integer arithmetic cannot
    // reenter the dictionary. Release any displaced owner outside the borrow.
    let result = unsafe {
        let right = Int::borrow(right);
        object(value).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            // Only Counter supplies a default for an integer subscription.
            // An explicit dict.get default always overrides that policy.
            let default = default.or_else(|| matches!(mapping.missing, Missing::Zero).then(|| Int::small(0).unwrap().0));
            let (sum, previous) = table!(&mut mapping.tables, table => update(table, key, default, &right, operation))?;
            mapping.update_ascii_int(key, sum);
            if previous.is_none() {
                mapping.keys_changed();
            }
            Ok(previous)
        })
    };
    crate::finish(result.map(drop), ());
}

/// # Safety
/// The caller roots an integer-valued dictionary, its exact scalar key, and an
/// integer operand. Operation zero adds and operation one subtracts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_accumulate_int(
    value: *const Object,
    key: Word,
    right: Word,
    operation: u32,
) {
    // SAFETY: the caller supplies the subscription operands above.
    unsafe { accumulate(value, key, None, right, operation) }
}

/// # Safety
/// Same contract as imre_dict_accumulate_int, with a rooted integer default.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_accumulate_default(
    value: *const Object,
    key: Word,
    default: Word,
    right: Word,
    operation: u32,
) {
    // SAFETY: the caller also roots the eagerly evaluated default.
    unsafe { accumulate(value, key, Some(default), right, operation) }
}

fn small_sum(value: Word, delta: i64) -> Option<Word> {
    if value & 1 == 0 {
        return None;
    }
    (value as i64).checked_add(delta).map(|n| n as Word)
}

/// When keys were inserted from this sequence, identity often proves a hit
/// directly. Validate each entry before writing, even after earlier matches.
fn ordered_prefix(
    entries: &mut [Option<Entry<StrOwner, Word>>],
    words: &[Word],
    delta: i64,
) -> usize {
    for (i, (entry, &word)) in entries.iter_mut().zip(words).enumerate() {
        let Some(entry) = entry else { return i };
        if StrOwner::as_ptr(&entry.key) as Word != word
            || crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed)
        {
            return i;
        }
        let Some(sum) = small_sum(entry.value, delta) else {
            return i;
        };
        entry.value = sum;
    }
    words.len()
}

/// Update a prefix with no calls to Python and no failed operations. Existing
/// positions stay stable: only insertion in a dense table with room is allowed.
/// The scalar loop handles promotion, allocation, missing subscriptions and
/// any special mapping state. All successful writes commit in original order.
///
/// # Safety
/// Every word must refer to a rooted native string.
unsafe fn count_prefix(
    table: &mut Table<StrOwner, Word>,
    words: &[Word],
    default: Word,
    delta: i64,
) -> usize {
    // Direct-mapped hints for frequent short words. Checking the complete
    // spelling makes collisions harmless. All-ones is not a packed UTF-8 key.
    // Initialize only on successful short-key updates. Long keys and prefixes
    // that immediately need promotion incur no clearing of the hint array.
    let mut recent: Option<[(u64, usize); 256]> = None;
    for (i, &word) in words.iter().enumerate() {
        if crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed) {
            return i;
        }
        // SAFETY: the exact list retains an immutable string at every position.
        let key = unsafe { StrOwner::borrow(word) };
        let packed = packed_key(key.as_bytes());
        let hint = packed.map(|id| {
            // Multiplicative hashing spreads variation in any byte across the slots.
            let slot = (id.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as usize;
            (id, slot)
        });
        let position = match (hint, &recent) {
            (Some((id, slot)), Some(cache)) if cache[slot].0 == id => cache[slot].1,
            _ => {
                let hash = key.table_hash();
                let position = match table.key_position(hash, &key).unwrap() {
                    Some(position) => position,
                    None => {
                        // Insertion cannot compact or grow either allocation.
                        if small_sum(default, delta).is_none()
                            || table.entries.len() != table.index.len()
                            || table.entries.len() == table.entries.capacity()
                            || table.index.len() == table.index.capacity()
                        {
                            return i;
                        }
                        let position = table.entries.len();
                        if table.insert_absent(hash, (*key).clone(), default).is_err() {
                            return i;
                        }
                        position
                    }
                };
                if let Some((id, slot)) = hint {
                    let cache = match &mut recent {
                        Some(cache) => cache,
                        None => {
                            let value = table.entries[position].as_ref().unwrap().value;
                            if small_sum(value, delta).is_none() {
                                return i;
                            }
                            recent.insert([(u64::MAX, usize::MAX); 256])
                        }
                    };
                    cache[slot] = (id, position);
                }
                position
            }
        };
        let entry = table.entries[position].as_mut().unwrap();
        let Some(sum) = small_sum(entry.value, delta) else {
            return i;
        };
        entry.value = sum;
    }
    words.len()
}

/// Return the tagged last index updated, or zero if the scalar loop must run.
/// The caller publishes that index and its original string before polling signals.
///
/// # Safety
/// Root an exact dict[str, int] and list[str], a nonnegative tagged list cursor,
/// and the two integer operands. Raw zero for default denotes subscription.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_count_strings(
    dict: *const Object,
    list: *const Object,
    start: Word,
    default: Word,
    delta: Word,
) -> Word {
    if delta & 1 == 0 {
        return 0;
    }
    // SAFETY: these exact types cannot alias. A concrete list roots every key
    // and the prefix neither dispatches callbacks nor releases heap integers.
    let done = unsafe {
        object(list).0.with(|storage| {
            let words = storage.sequence_storage();
            if words.kind != WordKind::STR {
                return 0;
            }
            object(dict).0.with_mut(|storage| {
                let mapping = storage.dictionary_mut();
                if mapping.order_version.is_some() || mapping.ascii_int.is_some() {
                    return 0;
                }
                let Tables::Str(table) = &mut mapping.tables else {
                    unreachable!()
                };
                let first = crate::usize_of(start >> 1);
                let remaining = &words.values[first..];
                let delta = delta as i64 - 1;
                if words.values.len() == table.entries.len() {
                    let n = ordered_prefix(&mut table.entries[first..], remaining, delta);
                    if n != 0 {
                        return n;
                    }
                }
                if remaining.len() < 16 {
                    return 0;
                }
                count_prefix(table, remaining, default, delta)
            })
        })
    };
    if done == 0 {
        0
    } else {
        start + (((done - 1) as Word) << 1)
    }
}
