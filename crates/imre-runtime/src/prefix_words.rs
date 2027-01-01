//! Each wide integer owns one immutable signed row of a shared block.

use super::{BigInt, Error, Int, Result, Shared, Word};
use num_bigint::Sign;
use std::{cell::Cell, mem::MaybeUninit};

// The three low union and extension tags stay available on every integer word.
pub(super) const TAG: Word = 8;
const SLOTS: usize = 32;
const MAX_WORDS: usize = 64;
// The magnitude bound for any accepted block fits beside its row width.
const _: () = assert!(MAX_WORDS * 64 <= u16::MAX as usize);

#[repr(align(16))]
struct Slot {
    index: u8,
    // A 64-bit payload and its sign fit beside the index without enlarging
    // the aligned slot. Cells are written once, before publication.
    high: Cell<Option<Sign>>,
    low: Cell<u64>,
}
const _: () = assert!(size_of::<Slot>() == 16);

// A slot's index recovers this block without a pointer per result.
#[repr(C)]
struct Block {
    slots: [Slot; SLOTS],
    bit_bound: u16,
    width: u16,
    words: Vec<u64>,
}

impl Block {
    fn new(bit_bound: u16, width: usize, words: Vec<u64>) -> Self {
        Self {
            slots: std::array::from_fn(|i| Slot {
                index: i as u8,
                low: Cell::new(0),
                high: Cell::new(None),
            }),
            bit_bound,
            width: width as u16,
            words,
        }
    }

    fn row(&self, index: usize) -> &[u64] {
        let width = usize::from(self.width);
        let offset = (index + 1) * width;
        &self.words[offset..offset + width]
    }
}

// Derive the pointer from the whole allocation. locate() recovers the
// start of that allocation to operate on its reference counts.
#[inline]
fn publish(block: Shared<Block>, index: usize) -> Int {
    assert!(index < SLOTS);
    let base = Shared::into_raw(block).cast::<Slot>();
    Int(base.wrapping_add(index).expose_provenance() | TAG)
}

/// A thread fills a partial block across calls. Each published integer
/// independently owns its immutable slot, including after thread cleanup.
#[inline]
pub(super) fn scalar(value: impl Into<i128>) -> Int {
    // Preserve the source width for specialization. An unsigned C result
    // never needs the negative or arbitrary-precision paths.
    let value = value.into();
    if let Some(small) = i64::try_from(value).ok().and_then(Int::immediate) {
        return small;
    }
    let high = match value >> 64 {
        0 => Sign::Plus,
        -1 => Sign::Minus,
        _ => return Int::new(BigInt::from(value)),
    };
    #[cold]
    fn fresh() -> (Shared<Block>, usize) {
        // The largest scalar magnitude is that of -2**64.
        (Shared::new(Block::new(65, 0, Vec::new())), 0)
    }
    thread_local! {
        static PARTIAL: Cell<Option<(Shared<Block>, usize)>> = const { Cell::new(None) };
    }
    PARTIAL.with(|partial| {
        let (block, index) = partial.take().unwrap_or_else(fresh);
        let slot = &block.slots[index];
        slot.low.set(value as u64);
        slot.high.set(Some(high));
        if index + 1 < SLOTS {
            partial.set(Some((Shared::clone(&block), index + 1)));
        }
        publish(block, index)
    })
}

/// A scalar cell carries its own extension bit. Only packed scans without
/// one need to load the block header and check the rest of the row.
#[inline]
pub(super) fn short(n: &Int) -> Option<i128> {
    let cell = slot(n);
    if let Some(high) = cell.high.get() {
        let low = i128::from(cell.low.get());
        return Some(if high == Sign::Minus {
            low - (1_i128 << 64)
        } else {
            low
        });
    }
    packed_short(n)
}

#[inline(never)]
fn packed_short(n: &Int) -> Option<i128> {
    // SAFETY: short checked the prefix tag. The borrowed integer owns its
    // slot, keeping the entire block and the indexed immutable row live.
    let words = unsafe {
        let (block, index) = locate(n.0);
        (&*block).row(index)
    };
    match *words {
        [low] => Some(i128::from(low as i64)),
        // All rows share a stride. A much larger neighbour can leave
        // redundant sign words above a perfectly representable value.
        [low, high, ref rest @ ..] if rest.iter().all(|&w| w == sign_extension(high)) => {
            Some((i128::from(high) << 64) | i128::from(low))
        }
        _ => None,
    }
}

/// The caller borrows or consumes a live reference to this packed integer.
unsafe fn locate(word: Word) -> (*const Block, usize) {
    let slot = (word & !TAG) as *const Slot;
    // SAFETY: the supplied slot belongs to the first field of its owning block.
    unsafe {
        let index = usize::from((*slot).index);
        (slot.sub(index).cast::<Block>(), index)
    }
}

pub(super) unsafe fn retain(word: Word) {
    // SAFETY: the supplied word roots its block.
    unsafe { Shared::increment_strong_count(locate(word).0) };
}

pub(super) unsafe fn release(word: Word) {
    // SAFETY: the supplied word transfers one strong reference to its block.
    unsafe { Shared::decrement_strong_count(locate(word).0) };
}

#[inline]
fn slot(n: &Int) -> &Slot {
    assert!(n.is_prefix());
    // SAFETY: n roots this packed slot throughout the borrow.
    unsafe { &*((n.0 & !TAG) as *const Slot) }
}

#[inline]
fn row<'a>(n: &'a Int, scratch: &'a mut MaybeUninit<[u64; 2]>) -> &'a [u64] {
    let slot = slot(n);
    if let Some(sign) = slot.high.get() {
        scratch.write([
            slot.low.get(),
            if sign == Sign::Minus { u64::MAX } else { 0 },
        ])
    } else {
        // SAFETY: n owns this immutable prefix row.
        let (block, index) = unsafe {
            let (block, index) = locate(n.0);
            (&*block, index)
        };
        block.row(index)
    }
}

pub(super) fn number(n: &Int) -> BigInt {
    from_words(row(n, &mut MaybeUninit::uninit()))
}

/// Borrow the low two's-complement word without copying the remaining digits.
///
/// # Safety
/// The caller roots a canonical integer. The result is raw bits, not a handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_low_word(value: Word) -> u64 {
    // SAFETY: the input remains live throughout this immutable borrow.
    let n = unsafe { Int::borrow(value) };
    low_word(&n)
}

/// Read a borrowed limb for fixed-width reductions. Inline values and
/// prefix rows are already in two's complement. Heap digits have a sign.
#[inline]
pub(super) fn low_word(n: &Int) -> u64 {
    if let Some(word) = n.as_inline() {
        return word as u64;
    }
    if n.is_prefix() {
        return row(n, &mut MaybeUninit::uninit())[0];
    }
    let big = n.big();
    let low = big.iter_u64_digits().next().unwrap_or(0);
    if big.sign() == Sign::Minus {
        low.wrapping_neg()
    } else {
        low
    }
}

fn from_words(words: &[u64]) -> BigInt {
    #[cfg(target_endian = "little")]
    {
        // SAFETY: all bytes of these initialized u64s are valid and immutable.
        let bytes =
            unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), size_of_val(words)) };
        BigInt::from_signed_bytes_le(bytes)
    }
    #[cfg(target_endian = "big")]
    {
        BigInt::from_signed_bytes_le(
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
    }
}

#[inline]
pub(super) fn bits(n: &Int) -> u64 {
    let mut scratch = MaybeUninit::uninit();
    let words = row(n, &mut scratch);
    let mask = sign_extension(*words.last().unwrap());
    let mut carry = u64::from(mask != 0);
    let mut bits = 0;
    for (i, &word) in words.iter().enumerate() {
        let (magnitude, overflow) = (word ^ mask).overflowing_add(carry);
        carry = u64::from(overflow);
        if magnitude != 0 {
            bits = i as u64 * 64 + u64::from(64 - magnitude.leading_zeros());
        }
    }
    bits
}

fn sign_extension(low: u64) -> u64 {
    ((low as i64) >> 63) as u64
}

/// Extend the operand to the row width. Negative magnitudes use complement plus one.
#[inline]
fn add_words<'a>(
    result: impl Iterator<Item = (u64, &'a mut u64)>,
    mut digits: impl Iterator<Item = u64>,
    fill: u64,
    flip: u64,
) {
    let mut carry = u64::from(flip != 0);
    for (left, out) in result {
        let right = digits.next().unwrap_or(fill) ^ flip;
        let sum = u128::from(left) + u128::from(right) + u128::from(carry);
        *out = sum as u64;
        carry = (sum >> 64) as u64;
    }
}

fn add<'a>(result: impl Iterator<Item = (u64, &'a mut u64)>, item: &Int) {
    if let Some(n) = item.as_inline() {
        let word = n as u64;
        add_words(result, std::iter::once(word), sign_extension(word), 0);
    } else if item.is_prefix() {
        let mut scratch = MaybeUninit::uninit();
        let words = row(item, &mut scratch);
        add_words(
            result,
            words.iter().copied(),
            sign_extension(*words.last().unwrap()),
            0,
        );
    } else {
        let n = item.big();
        let flip = if n.sign() == Sign::Minus { u64::MAX } else { 0 };
        add_words(result, n.iter_u64_digits(), 0, flip);
    }
}

fn add_in_place(words: &mut [u64], item: &Int) {
    add(words.iter_mut().map(|w| (*w, w)), item);
}

pub(super) fn extend(output: &mut Vec<Int>, items: &[Int]) -> Result<()> {
    for group in items.chunks(SLOTS) {
        let previous = output.last().unwrap();
        let largest = group.iter().map(Int::bits).fold(previous.bits(), u64::max);
        // Allow for the starting value plus up to SLOTS addends and a sign.
        const CARRY_BITS: u64 = (usize::BITS - SLOTS.leading_zeros()) as u64;
        let bit_bound = largest.saturating_add(CARRY_BITS);
        let width = signed_width(bit_bound);
        if width > MAX_WORDS {
            for item in group {
                output.push(output.last().unwrap().add(item));
            }
            continue;
        }
        let mut words = Vec::new();
        let count = (group.len() + 1) * width;
        words
            .try_reserve_exact(count)
            .map_err(|_| Error::allocation())?;
        words.resize(count, 0);
        let mut rows = words.chunks_exact_mut(width);
        let mut left = rows.next().unwrap();
        add_in_place(left, previous);
        for (out, item) in rows.zip(group) {
            add(left.iter().copied().zip(out.iter_mut()), item);
            left = out;
        }
        let block = Shared::try_new(Block::new(bit_bound as u16, width, words))
            .map_err(|_| Error::allocation())?;
        for (index, digits) in (0..SLOTS).zip(block.words[width..].chunks_exact(width)) {
            let low = digits[0];
            if digits[1..].iter().all(|&word| word == sign_extension(low))
                && let Some(small) = Int::small(low as i64)
            {
                output.push(small);
            } else {
                output.push(publish(Shared::clone(&block), index));
            }
        }
    }
    Ok(())
}

/// Number of words needed for the magnitude bits and one sign bit.
fn signed_width(magnitude_bits: u64) -> usize {
    (magnitude_bits / 64 + 1) as usize
}

/// Reduce materialized prefixes directly from their signed rows.
pub(super) fn sum<'a>(items: impl Iterator<Item = &'a Int> + Clone) -> Option<Int> {
    let upper = items.size_hint().1?;
    let carry = u64::from(usize::BITS - upper.saturating_sub(1).leading_zeros());
    let words = |bits: u64| signed_width(bits.saturating_add(carry));
    // Usually the bound already computed by the builder suffices to
    // size the sum. That lets us read each row's digits only once.
    let bound = |n: &Int| {
        if n.is_prefix() {
            // SAFETY: this packed integer roots its block.
            u64::from(unsafe { (*locate(n.0).0).bit_bound })
        } else {
            n.bits()
        }
    };
    let mut width = words(items.clone().map(bound).max()?);
    if width > MAX_WORDS {
        width = words(items.clone().map(Int::bits).max()?);
        if width > MAX_WORDS {
            return None;
        }
    }
    let mut result = vec![0; width];
    for item in items {
        add_in_place(&mut result, item);
    }
    Some(Int::new(from_words(&result)))
}

/// Write a short packed integer directly from its signed row. Groups of 19
/// decimal digits fit in one word, and the leading 128 bits use integer formatting.
pub(super) fn write_short_decimal(
    n: &Int,
    output: &mut impl std::fmt::Write,
    check_digits: bool,
) -> Option<std::fmt::Result> {
    let mut scratch = MaybeUninit::uninit();
    let words = row(n, &mut scratch);
    if words.len() > 4 {
        return None;
    }
    let mask = sign_extension(*words.last().unwrap());
    let mut magnitude = [0_u64; 4];
    let mut carry = u64::from(mask != 0);
    for (slot, &word) in magnitude.iter_mut().zip(words) {
        let (digit, overflow) = (word ^ mask).overflowing_add(carry);
        *slot = digit;
        carry = u64::from(overflow);
    }
    let mut length = magnitude.iter().rposition(|&v| v != 0).map_or(0, |i| i + 1);
    const BASE: u128 = 10_000_000_000_000_000_000;
    let mut tails = [0_u64; 3];
    let mut count = 0;
    while length > 2 {
        let mut remainder = 0_u128;
        for digit in magnitude[..length].iter_mut().rev() {
            let current = (remainder << 64) | u128::from(*digit);
            *digit = (current / BASE) as u64;
            remainder = current % BASE;
        }
        tails[count] = remainder as u64;
        count += 1;
        while length > 0 && magnitude[length - 1] == 0 {
            length -= 1;
        }
    }
    let head = (u128::from(magnitude[1]) << 64) | u128::from(magnitude[0]);
    let mut buffer = itoa::Buffer::new();
    let leading = buffer.format(head);
    if check_digits && !crate::integer_text::decimal_digits_allowed(leading.len() + count * 19) {
        return None;
    }
    Some((|| {
        if mask != 0 {
            output.write_char('-')?;
        }
        output.write_str(leading)?;
        let mut buffer = itoa::Buffer::new();
        for &tail in tails[..count].iter().rev() {
            let text = buffer.format(tail);
            output.write_str(&"0000000000000000000"[text.len()..])?;
            output.write_str(text)?;
        }
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_traits::{One, ToPrimitive};

    #[test]
    fn wide_prefixes_outlive_their_list() {
        let seed: BigInt = BigInt::one() << 110;
        let huge: BigInt = BigInt::one() << 5000;
        let operands: Vec<BigInt> = (0..99)
            .map(|i| match i {
                33 => huge.clone(),
                65 => -&huge,
                _ => BigInt::from(i - 48),
            })
            .collect();
        let mut expected = vec![seed.clone()];
        for operand in &operands {
            expected.push(expected.last().unwrap() + operand);
        }
        let items: Vec<_> = operands.into_iter().map(Int::new).collect();
        let output = crate::integer_prefixes(&items, Some(&Int::new(seed)))
            .ok()
            .unwrap();
        assert!(
            output
                .iter()
                .map(|n| n.big().into_owned())
                .eq(expected.iter().cloned())
        );
        let survivors: Vec<_> = [2, 32, 33, 34, 65, 66, 97, 99]
            .map(|i| (i, output[i].clone()))
            .into();
        assert!(survivors.iter().any(|(_, n)| n.0 & TAG != 0));
        drop(output);
        drop(items);
        for (i, n) in survivors {
            assert_eq!(n.big().as_ref(), &expected[i]);
            // SAFETY: n still owns the possibly packed digits.
            let low = unsafe { imre_int_low_word(n.0) };
            assert_eq!(BigInt::from(low), &expected[i] & BigInt::from(u64::MAX));
        }
    }

    #[test]
    fn bitwise_paths_agree_for_immediate_cell_scan_and_heap() {
        let mut numbers: Vec<_> = [
            i128::MIN,
            -(1 << 64),
            -(1 << 63) - 1,
            -(1 << 62),
            -1,
            0,
            1,
            (1 << 62) - 1,
            1 << 62,
            1 << 63,
            i128::from(u64::MAX),
            1 << 64,
            i128::MAX,
        ]
        .into_iter()
        .map(scalar)
        .collect();
        let huge: BigInt = BigInt::one() << 211;
        numbers.extend([Int::new(huge.clone()), Int::new(-huge)]);
        let seed = scalar(1_i128 << 120);
        let mut rows = vec![seed];
        extend(&mut rows, &[scalar(3), scalar(-7)]).ok().unwrap();
        assert!(rows[1].is_prefix());
        numbers.extend(rows);
        for a in &numbers {
            for b in &numbers {
                let (x, y) = (a.big(), b.big());
                for (op, expected) in [(5, &*x & &*y), (6, &*x | &*y), (7, &*x ^ &*y)] {
                    let actual = crate::integer_binary(a, b, op).ok().unwrap();
                    assert_eq!(*actual.big(), expected);
                    assert_eq!(actual.as_i128(), expected.to_i128());
                }
            }
        }
    }

    #[test]
    fn extended_scalars_retain_all_payload_bits_and_never_own_storage() {
        let mut rows = Vec::new();
        for n in [1_i64 << 62, (1_i64 << 62) + 1, (1_i64 << 62) + 2, i64::MAX] {
            let item = scalar(n);
            assert_eq!(item.0 & 3, 2);
            assert!(!item.is_prefix());
            assert_eq!(item.as_small(), None);
            assert_eq!(item.as_extended(), Some(n));
            assert_eq!(*item.big(), BigInt::from(n));
            // SAFETY: the extended value remains rooted through this read.
            assert_eq!(unsafe { imre_int_low_word(item.0) }, n as u64);
            assert_eq!(item.bits(), 63);
            assert_eq!(item.bit_count().to_i64(), Some(i64::from(n.count_ones())));
            assert!(item.cmp(&Int::new(BigInt::from(n))).is_eq());
            let copy = item.clone();
            drop(item);
            rows.push(copy);
        }
        let expected: BigInt = rows.iter().map(|v| v.big().into_owned()).sum();
        let total = sum(rows.iter()).unwrap();
        assert_eq!(*total.big(), expected);
        assert!(scalar(1_i128 << 63).as_extended().is_none());
        assert!(scalar(i64::MIN).as_extended().is_none());
    }

    #[test]
    fn scalar_rows_survive_partial_and_complete_blocks() {
        let cases = [i128::MIN, i128::MAX, i128::from(u64::MAX), 1 << 63, -42];
        let numbers = cases.repeat(SLOTS + 1);
        let rows: Vec<_> = numbers.iter().copied().map(scalar).collect();
        let survivors: Vec<_> = rows.iter().step_by(3).cloned().collect();
        drop(rows);
        for (n, &expected) in survivors.iter().zip(numbers.iter().step_by(3)) {
            assert_eq!(n.as_i128(), Some(expected));
            assert_eq!(*n.big(), BigInt::from(expected));
        }
    }

    #[test]
    fn sum_retains_the_fast_path_at_the_digit_limit() {
        let start: BigInt = BigInt::one() << (MAX_WORDS * 64 - 8);
        let mut rows = vec![Int::new(start.clone())];
        extend(&mut rows, &vec![scalar(0); SLOTS]).ok().unwrap();
        // The block fits. Its conservative bound for the sum is one
        // word too large, but the exact lengths still fit MAX_WORDS.
        assert!(rows[1..].iter().all(Int::is_prefix));
        assert_eq!(*sum(rows[1..].iter()).unwrap().big(), start * SLOTS);
    }

    #[test]
    fn mixed_sum_preserves_large_negative_carries() {
        let low = -(1i128 << 64);
        let scalars = vec![scalar(low); SLOTS];
        let mut rows = vec![Int::new(BigInt::from(u64::MAX))];
        extend(&mut rows, &scalars).ok().unwrap();
        rows.extend(scalars);
        rows.push(scalar(-42));
        let want: BigInt = rows.iter().map(|n| n.big().into_owned()).sum();
        assert_eq!(*sum(rows.iter()).unwrap().big(), want);
    }
}
