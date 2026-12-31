//! Single-probe arithmetic on exact numeric dictionary values.
use super::*;
use crate::Word;

/// Subtract the right operand's tag before the arithmetic. In particular
/// the minimum immediate can be subtracted without first negating it.
#[inline]
fn immediate_result(left: Word, right: Word, operation: u32) -> Option<Word> {
    if left & right & 1 == 0 {
        return None;
    }
    let delta = right as i64 - 1;
    match operation {
        0 => (left as i64).checked_add(delta),
        1 => (left as i64).checked_sub(delta),
        _ => None,
    }
    .map(|sum| sum as Word)
}

/// Add to an existing float or insert `default + delta`.
///
/// # Safety
/// The caller roots an exact dict[str, float] and string key. Both operands
/// are evaluated without side effects, so the intermediate default is unobservable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_add_float_default(
    value: *const Object,
    key: usize,
    default: f64,
    delta: f64,
) -> u32 {
    // SAFETY: the exact inputs stay rooted and float addition cannot reenter Python.
    let result = unsafe {
        let key = StrOwner::borrow(key);
        object(value).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            let Tables::Str(table) = &mut mapping.tables else {
                unreachable!()
            };
            let add = move |left: f64| (left + delta).to_bits() as usize;
            let (_, inserted) = table.store_hashed(&key, add(default), move |slot, _| {
                *slot = add(f64::from_bits(*slot as u64));
            })?;
            if inserted {
                mapping.keys_changed();
            }
            Ok(1)
        })
    };
    crate::finish(result, 0)
}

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
    let sum = if let Some(sum) = immediate_result(left.0, right.0, operation) {
        Int(sum)
    } else {
        crate::integer_binary(&left, right, operation)?
    };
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

/// Consume a private concatenation as a lookup key. A hit on a compact
/// pair of byte spans only needs a borrowed string. Fall back before any
/// mutation on long inputs, handles, caches or boxed arithmetic.
///
/// # Safety
/// The caller roots a dict[str, int], the two descriptors and their
/// sources as for imre_str_concat_parts, and both integer arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_accumulate_pair(
    dict: *const Object,
    parts: *const super::super::StringPart,
    default: Word,
    right: Word,
    operation: u32,
) {
    // SAFETY: the caller supplies exactly two rooted fragments.
    let pair = unsafe { &*parts.cast::<[super::super::StringPart; 2]>() };
    let length = pair[0].length.saturating_add(pair[1].length);
    if length <= size_of::<String>() as Word && pair[0].length != 0 && pair[1].length != 0 {
        let mut bytes = [0u8; size_of::<String>()];
        let text = &mut bytes[..crate::usize_of(length)];
        let (first, second) = text.split_at_mut(crate::usize_of(pair[0].length));
        // SAFETY: the saturating length check excludes both handle sentinels.
        // The complete UTF-8 fragments are readable and disjoint from bytes.
        let key = unsafe {
            first.copy_from_slice(pair[0].as_str().as_bytes());
            second.copy_from_slice(pair[1].as_str().as_bytes());
            std::str::from_utf8_unchecked(text)
        };
        // SAFETY: only immediate arithmetic and exact string operations occur
        // under this borrow. The caller keeps the dictionary live.
        let applied = unsafe {
            object(dict).0.with_mut(|storage| {
                let mapping = storage.dictionary_mut();
                if mapping.ascii_int.is_some() {
                    return false;
                }
                let Tables::Str(table) = &mut mapping.tables else {
                    unreachable!()
                };
                let mut hash = 0;
                let position = numbered_position(&table.entries, key).or_else(|| {
                    hash = string_hash(key);
                    table.position(hash, key)
                });
                if let Some(i) = position {
                    let entry = table.entries[i].as_mut().unwrap();
                    let Some(next) = immediate_result(entry.value, right, operation) else {
                        return false;
                    };
                    entry.value = next;
                } else {
                    let Some(initial) = immediate_result(default, right, operation) else {
                        return false;
                    };
                    let Ok(owner) = super::super::text::try_owned_string(key) else {
                        return false;
                    };
                    if table.insert_absent(hash, owner, initial).is_err() {
                        return false;
                    }
                    mapping.keys_changed();
                }
                true
            })
        };
        if applied {
            return;
        }
    }
    // SAFETY: ordinary concatenation owns its result until after the store.
    // A failed concat has already recorded the exception for the native caller.
    unsafe {
        let key = super::super::imre_str_concat_parts(parts, 2);
        if !key.is_null() {
            let _owner = StrOwner::from_raw(key);
            accumulate(dict, key as Word, Some(default), right, operation);
        }
    }
}

fn small_sum(value: Word, delta: i64) -> Option<Word> {
    if value & 1 == 0 {
        return None;
    }
    (value as i64).checked_add(delta).map(|n| n as Word)
}

/// Populate the already reserved part of an empty integer dictionary.
/// Return the tagged next key, or raw zero for no progress. A zero value
/// argument selects the induction variable, otherwise it is a tagged constant.
///
/// # Safety
/// The caller roots a dict[int, int] (or supplies null) and integer bounds.
/// The slice of unused capacity is exclusively owned for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_fill_range(
    owner: *const Object,
    first: Word,
    end: Word,
    value: Word,
) -> Word {
    if owner.is_null() || first & end & 1 == 0 || (value != 0 && value & 1 == 0) {
        return 0;
    }
    let start = first as i64 >> 1;
    let stop = end as i64 >> 1;
    if stop <= start {
        return 0;
    }
    // SAFETY: the receiver stays live and only immediate integers are stored.
    unsafe {
        object(owner).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            if mapping.order_version.is_some() || mapping.value_kind.raw() != 2 {
                return 0;
            }
            let Tables::Int(table) = &mut mapping.tables else {
                return 0;
            };
            if !table.entries.is_empty()
                || !table.index.is_empty()
                || !matches!(table.prefix.locator, Locator::Stride(..))
            {
                return 0;
            }
            // No growth, callbacks or exceptional edges. Preserve the fully
            // initialized prefix even when a signal arrives during the fill.
            let room = table.entries.capacity().min(MAX_SPECULATIVE_ENTRIES);
            let limit = (stop - start).min(room as i64);
            for offset in 0..limit {
                if crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let word = ((start + offset) << 1 | 1) as Word;
                table.entries.push(Some(Entry {
                    hash: 0,
                    key: IntKey(Int(word)),
                    value: if value == 0 { word } else { value },
                }));
            }
            let count = table.entries.len();
            if count == 0 {
                return 0;
            }
            table.prefix = Prefix {
                locator: Locator::Stride(start, 1),
                end: count,
                live: count,
            };
            (((start + count as i64) << 1) | 1) as Word
        })
    }
}

/// Try d[k] = d.pop(k) + delta. Reuse a direct index slot while moving the
/// updated entry to the end, preserving the hole visible to active iterators.
/// If the normal pop would compact the table, leave both operations to it.
///
/// # Safety
/// The caller keeps the int-to-int dictionary and both integer operands rooted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_move_add(dict: *const Object, key: Word, delta: Word) -> bool {
    if key & delta & 1 == 0 {
        return false;
    }
    // SAFETY: the dictionary remains live and an immediate update cannot reenter it.
    unsafe {
        object(dict).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            let Tables::Int(table) = &mut mapping.tables else {
                return false;
            };
            let tail = table.entries.len();
            if tail != table.prefix.end
                || tail == table.entries.capacity()
                || tail >= u32::MAX as usize
                || (tail >= 32 && tail > table.prefix.live.saturating_sub(1) * 2)
            {
                return false;
            }
            let Locator::Direct(positions) = &mut table.prefix.locator else {
                return false;
            };
            let slot = residue(key, positions.len());
            let pos = positions[slot] as usize;
            let Some(Some(entry)) = table.entries.get_mut(pos) else {
                return false;
            };
            if entry.key.word() != key {
                return false;
            }
            let Some(sum) = small_sum(entry.value, delta as i64 - 1) else {
                return false;
            };
            entry.value = sum;
            let moved = table.entries[pos].take();
            table.entries.push(moved);
            positions[slot] = tail as u32;
            table.prefix.end += 1;
            mapping.keys_changed();
            mapping.keys_changed();
            true
        })
    }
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

/// Strict order by (byte length, bytes) is sufficient for distinctness,
/// including across decimal width changes. Confirm the whole sequence
/// before any write. The index can stay dormant for later ordered passes.
///
/// # Safety
/// All words are immutable string handles rooted by an independent list.
unsafe fn ordered_batch(
    table: &mut Table<StrOwner, Word>,
    words: &[Word],
    initial: Word,
) -> Option<usize> {
    if !table.entries.is_empty() || !(256..=MAX_SPECULATIVE_ENTRIES).contains(&words.len()) {
        return None;
    }
    // SAFETY: the caller keeps all strings live until the batch finishes.
    let bytes = |word: Word| unsafe { (&*(word as *const Str)).as_bytes() };
    let mut previous = bytes(words[0]);
    for (i, &word) in words[1..].iter().enumerate() {
        if i & 1023 == 0 && crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let next = bytes(word);
        if (previous.len(), previous) >= (next.len(), next) {
            return None;
        }
        previous = next;
    }
    table.reserve(words.len()).ok()?;
    let deferred = crate::fallible_box::try_box(DeferredIndex {
        reserved: Cell::new(HashTable::new()),
        ready: OnceCell::new(),
    })
    .ok()?;
    deferred.reserved.set(std::mem::take(&mut table.index));
    table.prefix.locator = Locator::Ordered(deferred);
    for &word in words {
        if crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        // SAFETY: the input list owns each string. The new entry acquires it.
        let key = unsafe { StrOwner::acquire_word(word) };
        table.entries.push(Some(Entry {
            hash: key.table_hash(),
            key,
            value: initial,
        }));
    }
    Some(table.entries.len())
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
    let can_insert =
        small_sum(default, delta).is_some() && table.entries.len() == table.index.len();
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
                let position = if can_insert
                    && table.entries.len() < table.entries.capacity()
                    && table.index.len() < table.index.capacity()
                {
                    // A vacancy cannot allocate, compact the entries or invalidate
                    // any cached positions. The hash probe doubles as the insert.
                    let slot = table.index.entry(
                        hash,
                        |&i| {
                            let e = table.entries[i].as_ref().unwrap();
                            e.hash == hash && e.key.same_key(&key)
                        },
                        |_| unreachable!(),
                    );
                    match slot {
                        hashbrown::hash_table::Entry::Occupied(slot) => *slot.get(),
                        hashbrown::hash_table::Entry::Vacant(slot) => {
                            let position = table.entries.len();
                            table.entries.push(Some(Entry {
                                hash,
                                key: (*key).clone(),
                                value: default,
                            }));
                            slot.insert(position);
                            position
                        }
                    }
                } else {
                    let Some(position) = table.key_position(hash, &key).unwrap() else {
                        return i;
                    };
                    position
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
                if let Some(initial) = small_sum(default, delta)
                    && let Some(n) = ordered_batch(table, remaining, initial)
                {
                    return n;
                }
                // A long dense prefix with one new entry per input predicts
                // continued growth. Limit the hint both absolutely and relative
                // to observed cardinality. A failed hint has no Python effects.
                if (1024..MAX_SPECULATIVE_ENTRIES).contains(&first)
                    && first == table.index.len()
                    && first == table.entries.len()
                    && small_sum(default, delta).is_some()
                {
                    let hint = remaining
                        .len()
                        .min(first * 32)
                        .min(MAX_SPECULATIVE_ENTRIES - first);
                    let _ = table.reserve(hint);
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

/// Count a private whitespace split without constructing a list. A zero
/// return means completion. Otherwise return the tagged cursor at which the
/// caller must resume the ordinary split loop. Misses retain the split key,
/// hits compare borrowed UTF-8 and need no new owner until the final target.
///
/// # Safety
/// The caller roots an exact dict[str, int], an immutable string and the
/// integer default and delta. A raw zero default denotes subscription.
/// When present, `last` receives a new string owner or null if no key was
/// consumed. Omit it only when the target is dead outside the update.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dict_split_prefix(
    dict: *const Object,
    text: *const Str,
    default: Word,
    delta: Word,
    mut last: Option<&mut *const Str>,
) -> Word {
    if let Some(out) = last.as_deref_mut() {
        *out = std::ptr::null();
    }
    if delta & 1 == 0 {
        return 1;
    }
    // SAFETY: text remains rooted and is disjoint from the dictionary.
    let line = unsafe { ManuallyDrop::new(StrOwner::from_raw(text)) };
    if line.len() > (i64::MAX >> 1) as usize {
        return 1;
    }
    let delta = delta as i64 - 1;
    let mut current = None;
    // SAFETY: the update uses only exact strings and immediate integers.
    // No callback or owner finalizer can re-enter the borrowed storage.
    let cursor = unsafe {
        object(dict).0.with_mut(|storage| {
            let mapping = storage.dictionary_mut();
            if mapping.order_version.is_some() || mapping.ascii_int.is_some() {
                return 1;
            }
            let Tables::Str(table) = &mut mapping.tables else {
                unreachable!()
            };
            let mut cursor = 1;
            for part in super::super::whitespace_words(&line) {
                if crate::signals::TRIPPED.load(std::sync::atomic::Ordering::Relaxed) {
                    return cursor;
                }
                let hash = string_hash(part);
                let position = table
                    .hash_index()
                    .find(hash, |&i| {
                        let e = table.entries[i].as_ref().unwrap();
                        e.hash == hash && e.key.as_str() == part
                    })
                    .copied();
                let owner = if let Some(i) = position {
                    let entry = table.entries[i].as_mut().unwrap();
                    let Some(next) = small_sum(entry.value, delta) else {
                        return cursor;
                    };
                    entry.value = next;
                    None
                } else {
                    let Some(initial) = small_sum(default, delta) else {
                        return cursor;
                    };
                    let key = super::super::text::split_owner(&line, part);
                    let saved = last.is_some().then(|| key.clone());
                    if table.insert_absent(hash, key, initial).is_err() {
                        return cursor;
                    }
                    saved
                };
                current = Some((part, owner));
                cursor += 2;
            }
            0
        })
    };
    if let (Some(last), Some((part, owner))) = (last, current) {
        let value = owner.unwrap_or_else(|| super::super::text::split_owner(&line, part));
        *last = StrOwner::into_raw(value);
    }
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_updates_agree_with_wide_arithmetic() {
        let tag = |n: i64| Int::small(n).unwrap().into_raw();
        let values = [-(1i64 << 62), -13, -1, 0, 1, 13, (1i64 << 62) - 1];
        for x in values {
            for y in values {
                for op in [0, 1] {
                    let expected = if op == 0 {
                        x.checked_add(y)
                    } else {
                        x.checked_sub(y)
                    };
                    assert_eq!(
                        immediate_result(tag(x), tag(y), op),
                        expected.and_then(Int::small).map(Int::into_raw)
                    );
                }
            }
        }
        assert_eq!(immediate_result(2, tag(1), 0), None);
        assert_eq!(immediate_result(tag(1), 2, 1), None);
    }

    #[test]
    fn split_updates_can_discard_or_publish_the_last_completed_token() {
        let line = StrOwner::new(Str::new("é  two\u{3000}é"));
        let later = StrOwner::new(Str::new("two missing é"));
        let key = StrOwner::new(Str::new("é"));
        let mut out = std::ptr::null();
        // SAFETY: the owners root the string inputs and dict[str, int].
        // Each non-null output transfers exactly one new strong owner.
        unsafe {
            let owner = crate::ObjectOwner::from_raw(imre_dict_new(3, 2));
            let table = crate::ObjectOwner::as_ptr(&owner);
            let input = StrOwner::as_ptr(&line);
            let zero = Int::small(0).unwrap().into_raw();
            let one = Int::small(1).unwrap().into_raw();
            assert_eq!(imre_dict_split_prefix(table, input, zero, one, None), 0);
            assert_eq!(
                imre_dict_split_prefix(table, input, zero, one, Some(&mut out)),
                0
            );
            assert!(!out.is_null());
            let last = StrOwner::from_raw(out);
            assert_eq!(last.as_str(), "é");
            let partial =
                imre_dict_split_prefix(table, StrOwner::as_ptr(&later), 0, one, Some(&mut out));
            assert_eq!(Int(partial).as_small(), Some(1));
            assert!(!out.is_null());
            let prior = StrOwner::from_raw(out);
            assert_eq!(prior.as_str(), "two");
            let value = Int(imre_dict_get(table, key.word()));
            assert_eq!(value.as_small(), Some(4));
            assert_eq!(Int(imre_dict_len(table)).as_small(), Some(2));
        }
    }

    #[test]
    fn dense_keys_defer_only_the_lookup_index() {
        let strings = (0..512)
            .map(|i| StrOwner::new(Str::new(format!("prefix {i}"))))
            .collect::<Vec<_>>();
        let words = strings.iter().map(ScalarKey::word).collect::<Vec<_>>();
        for operation in 0..5 {
            let mut table = Table::new();
            // SAFETY: strings owns every word for the duration of the test.
            assert_eq!(unsafe { ordered_batch(&mut table, &words, 3) }, Some(512));
            assert_eq!(table.len(), 512);
            assert_eq!(numbered_position(&table.entries, "prefix 7"), Some(7));
            for miss in [
                "prefix 007",
                "prefix 700",
                "other 7",
                "prefix ７",
                "prefix 1000000007",
                "",
            ] {
                assert_eq!(numbered_position(&table.entries, miss), None);
            }
            assert_eq!(ordered_prefix(&mut table.entries, &words, 2), 512);
            assert!(
                matches!(&table.prefix.locator, Locator::Ordered(d) if d.ready.get().is_none())
            );
            match operation {
                0 => {
                    assert_eq!(table.position(string_hash("prefix 7"), "prefix 7"), Some(7));
                    assert_eq!(table.position(string_hash("missing"), "missing"), None);
                    assert!(table.remove(&strings[7]).unwrap().is_some());
                    assert!(table.insert(strings[7].clone(), 11).ok().unwrap().is_none());
                    assert_eq!(numbered_position(&table.entries, "prefix 7"), None);
                    assert_eq!(
                        table.position(string_hash("prefix 7"), "prefix 7"),
                        Some(512)
                    );
                }
                1 => {
                    let (key, value) = table.pop_last().unwrap();
                    drop(key);
                    assert_eq!(value, 5);
                    assert_eq!(table.len(), 511);
                }
                2 => {
                    let key = StrOwner::new(Str::new("extra"));
                    assert!(table.insert(key, 13).ok().unwrap().is_none());
                }
                3 => {
                    // SAFETY: the input string is still independently owned.
                    let result = unsafe { table.store_borrowed::<true>(words[7], 9) };
                    assert_eq!(result.ok(), Some((5, false)));
                }
                _ => {
                    let mut copy = Table::new();
                    assert!(table.copy_keys(&mut copy).is_ok());
                    assert_eq!(copy.len(), 512);
                    assert_eq!(copy.position(string_hash("prefix 7"), "prefix 7"), Some(7));
                }
            }
            assert_eq!(table.position(string_hash("prefix 0"), "prefix 0"), Some(0));
            assert_eq!(table.hash_index().len(), table.len());
        }
        let mut duplicate = words.clone();
        duplicate[432] = words[431];
        let mut table = Table::new();
        // SAFETY: duplicate entries borrow the same rooted string.
        assert_eq!(unsafe { ordered_batch(&mut table, &duplicate, 3) }, None);
        assert_eq!(table.len(), 0);
        assert!(strings.iter().all(|s| StrOwner::strong_count(s) == 1));
    }
}
