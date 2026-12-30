//! Collapse repeated passes of a stable scatter-add into a single list update.

use super::{Int, List, MAX_SMALL, MIN_SMALL, Word, normalized_index, signals};
use std::sync::atomic::Ordering;

fn update(items: &mut [Int], indices: &[Int], rounds: i64, delta: i64) -> Option<Word> {
    // Keep speculative work bounded even for enormous, mostly untouched lists.
    // The ordinary loop also handles an empty source without rebinding its target.
    const LIMIT: usize = 1 << 20;
    if indices.is_empty()
        || indices.len() > LIMIT
        || items.len() > LIMIT
        || items.len() > indices.len() * 4
    {
        return None;
    }
    let mut counts = Vec::new();
    counts.try_reserve_exact(items.len()).ok()?;
    counts.resize(items.len(), 0_i64);
    for (i, key) in indices.iter().enumerate() {
        if i % 4096 == 0 && signals::TRIPPED.load(Ordering::Relaxed) {
            return None;
        }
        let at = normalized_index(isize::try_from(key.as_small()?).ok()?, items.len())?;
        counts[at] += 1;
    }

    // Every write to a given element moves it in the same direction. If the
    // initial and final values fit, no intermediate write promotes to a BigInt.
    // Transform the counts in place. No writes to Python storage until every
    // check succeeds, so even a late IndexError can replay the original loop.
    let step = i128::from(delta) * i128::from(rounds);
    for (count, item) in counts.iter_mut().zip(&*items) {
        let change = step.checked_mul(i128::from(*count))?;
        let value = change.checked_add(i128::from(item.as_small()?))?;
        *count = i64::try_from(value).ok()?;
        if !(MIN_SMALL..=MAX_SMALL).contains(count) {
            return None;
        }
    }
    if signals::TRIPPED.load(Ordering::Relaxed) {
        return None;
    }
    for (value, item) in counts.into_iter().zip(items) {
        *item = Int::small(value).unwrap();
    }
    Some(indices.last()?.0)
}

/// Returns the final tagged index, or zero to execute all original updates.
///
/// # Safety
/// Both lists and all integer operands must be rooted by the caller. No
/// concurrent or reentrant access to either list is permitted during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_list_repeat_add(
    destination: *const List,
    source: *const List,
    first: Word,
    stop: Word,
    delta: Word,
) -> Word {
    if destination == source || (first & stop & delta & 1) == 0 {
        return 0;
    }
    let rounds = ((stop as i64) >> 1) - ((first as i64) >> 1);
    if rounds < 2 {
        return 0;
    }
    // SAFETY: the two storage cells are distinct and rooted. The operation
    // cannot reenter Python. Only immediate integers are read or replaced.
    unsafe {
        (*source).0.with(|keys| {
            (*destination).0.with_slots_mut(|items| {
                update(items, keys, rounds, (delta as i64) >> 1).unwrap_or(0)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scatter_add_replays_without_partial_writes() {
        let mut items = [Int::from(10_i64), Int::from(20_i64)];
        let indices = [Int::from(0_i64), Int::from(1_i64), Int::from(-1_i64)];
        let invalid = [Int::from(1_i64), Int::from(-3_i64)];
        assert!(update(&mut items, &invalid, 3, 4).is_none());
        assert!(update(&mut items, &indices, 2, MAX_SMALL / 3).is_none());
        assert!(update(&mut items, &indices, i64::MAX, MIN_SMALL).is_none());
        assert_eq!(items.each_ref().map(Int::as_small), [Some(10), Some(20)]);
        assert_eq!(update(&mut items, &indices, 4, -3), Some(indices[2].0));
        assert_eq!(items.each_ref().map(Int::as_small), [Some(-2), Some(-4)]);
    }
}
