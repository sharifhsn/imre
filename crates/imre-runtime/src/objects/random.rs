//! Module-level random draws share one MT19937 state, as in CPython 3.14.
//! The original generator and Python semantics are distributed under the notices
//! in licenses/MT19937.txt and licenses/CPython.txt.
use crate::Word;

use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use num_bigint::{BigInt, BigUint, Sign};
use num_traits::{ToPrimitive, Zero};
use sha2::{Digest, Sha512};

use super::exceptions::{Error, Kind, Result, finish};
use super::{Bytes, Int, Str};

const N: usize = 624;
const M: usize = 397;

pub(crate) struct Generator {
    state: [u32; N],
    tempered: [u32; N],
    index: usize,
}

impl Generator {
    fn from_key(key: &[u32]) -> Self {
        let key = if key.is_empty() { &[0] } else { key };
        let mut state = [0u32; N];
        state[0] = 19_650_218;
        let mix = |x: u32, factor| (x ^ (x >> 30)).wrapping_mul(factor);
        for i in 1..N {
            state[i] = mix(state[i - 1], 1_812_433_253).wrapping_add(i as u32);
        }
        let mut i = 1;
        for j in 0..N.max(key.len()) {
            let j = j % key.len();
            state[i] = (state[i] ^ mix(state[i - 1], 1_664_525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            if i == N {
                state[0] = state[N - 1];
                i = 1;
            }
        }
        for _ in 1..N {
            state[i] = (state[i] ^ mix(state[i - 1], 1_566_083_941)).wrapping_sub(i as u32);
            i += 1;
            if i == N {
                state[0] = state[N - 1];
                i = 1;
            }
        }
        state[0] = 1 << 31;
        Self {
            state,
            tempered: [0; N],
            index: N,
        }
    }

    pub(crate) fn from_entropy() -> Self {
        let mut seed = [0; N * 4];
        if getrandom::fill(&mut seed).is_ok() {
            return Self::from_key(&std::array::from_fn::<_, N, _>(|i| {
                u32::from_ne_bytes(seed[i * 4..i * 4 + 4].try_into().unwrap())
            }));
        }
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        #[cfg(unix)]
        let mono = {
            let mut value = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: clock_gettime writes to this live timespec.
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut value) };
            (value.tv_sec as u64)
                .wrapping_mul(1_000_000_000)
                .wrapping_add(value.tv_nsec as u64)
        };
        #[cfg(not(unix))]
        let mono = {
            use std::time::Instant;
            static START: OnceLock<Instant> = OnceLock::new();
            START.get_or_init(Instant::now).elapsed().as_nanos() as u64
        };
        Self::from_key(&[
            wall as u32,
            (wall >> 32) as u32,
            std::process::id(),
            mono as u32,
            (mono >> 32) as u32,
        ])
    }

    pub(crate) fn from_integer(seed: &Int) -> Self {
        Self::from_key(&seed.big().magnitude().to_u32_digits())
    }

    pub(crate) fn from_seed_bytes(bytes: &[u8]) -> Self {
        let mut data = bytes.to_vec();
        data.extend_from_slice(&Sha512::digest(bytes));
        Self::from_key(&BigUint::from_bytes_be(&data).to_u32_digits())
    }

    // The wrap points for both indices are fixed. Splitting the recurrence
    // keeps the interior loops contiguous. The second part reads earlier
    // *updated* words, as does the last step through state[0].
    #[inline(never)]
    fn refill(&mut self) {
        fn twist(current: u32, next: u32, source: u32) -> u32 {
            let y = (current & 0x8000_0000) | (next & 0x7fff_ffff);
            source ^ (y >> 1) ^ (0u32.wrapping_sub(y & 1) & 0x9908_b0df)
        }
        let state = &mut self.state;
        for i in 0..N - M {
            state[i] = twist(state[i], state[i + 1], state[i + M]);
        }
        for i in N - M..N - 1 {
            state[i] = twist(state[i], state[i + 1], state[i - (N - M)]);
        }
        state[N - 1] = twist(state[N - 1], state[0], state[M - 1]);
        // Tempering is independent across lanes. Retain the updated
        // recurrence for the next refill and publish results in the same
        // word order to every consumer, including split random() pairs.
        for (input, output) in self.state.iter().zip(self.tempered.iter_mut()) {
            let mut y = *input;
            y ^= y >> 11;
            y ^= (y << 7) & 0x9d2c_5680;
            y ^= (y << 15) & 0xefc6_0000;
            *output = y ^ (y >> 18);
        }
        self.index = 0;
    }

    #[inline]
    fn word(&mut self) -> u32 {
        if self.index == N {
            self.refill();
        }
        let word = self.tempered[self.index];
        self.index += 1;
        word
    }

    // Match the Python word stream exactly. A partial word contributes its
    // high bits, after any complete lower word. Zero bits consume no draw.
    #[inline]
    fn bits64(&mut self, count: u32) -> u64 {
        match count {
            0 => 0,
            1..=32 => u64::from(self.word() >> (32 - count)),
            33..=64 => {
                let low = u64::from(self.word());
                let high = u64::from(self.word() >> (64 - count));
                low | (high << 32)
            }
            _ => unreachable!(),
        }
    }

    fn below64(&mut self, stop: u64) -> u64 {
        debug_assert_ne!(stop, 0);
        let width = stop.ilog2() + 1;
        loop {
            let value = self.bits64(width);
            if value < stop {
                return value;
            }
        }
    }

    fn bits(&mut self, count: u64) -> Result<BigUint> {
        if count == 0 {
            return Ok(BigUint::zero());
        }
        if count <= 32 {
            return Ok(BigUint::from(self.word() >> (32 - count)));
        }
        let n = usize::try_from(count.div_ceil(32)).map_err(|_| Error::memory_error())?;
        let mut limbs = Vec::new();
        limbs
            .try_reserve_exact(n)
            .map_err(|_| Error::memory_error())?;
        for _ in 1..n {
            limbs.push(self.word());
        }
        limbs.push(self.word() >> ((32 - count % 32) % 32));
        Ok(BigUint::new(limbs))
    }

    pub(crate) fn random(&mut self) -> f64 {
        let high = u64::from(self.word() >> 5);
        let low = u64::from(self.word() >> 6);
        ((high << 26) | low) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn getrandbits(&mut self, count: &Int) -> Result<BigInt> {
        let count = count.big();
        if count.sign() == Sign::Minus {
            Err(Error::new(Kind::ValueError, "Cannot convert negative int"))
        } else if let Some(n) = count.to_u64() {
            self.bits(n).map(BigInt::from)
        } else {
            Err(Error::new(
                Kind::OverflowError,
                "Python int too large for C uint64_t",
            ))
        }
    }

    fn below(&mut self, stop: &BigUint) -> Result<BigUint> {
        debug_assert!(!stop.is_zero());
        loop {
            let value = self.bits(stop.bits())?;
            if value < *stop {
                return Ok(value);
            }
        }
    }
}

/// Draw from the module generator without imposing the sequence length limit used by choice.
pub(crate) fn random_below(stop: &BigUint) -> Result<BigUint> {
    with_generator(|rng| rng.below(stop))
}

static STATE: OnceLock<Mutex<Generator>> = OnceLock::new();

fn shared() -> MutexGuard<'static, Generator> {
    STATE
        .get_or_init(|| Mutex::new(Generator::from_entropy()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// The compiler can rule out threads and native extensions for an
// executable. All operations must still advance exactly one module
// stream, including integer, sequence and shuffle operations. Keep the
// synchronized stream as the default for embedding and concurrent code.
enum Stream {
    Shared,
    Local(Option<Box<Generator>>),
}

thread_local! {
    static STREAM: RefCell<Stream> = const { RefCell::new(Stream::Shared) };
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_random_single_thread() {
    // Called at entry only. Do not touch the entropy source unless a
    // draw actually precedes the first explicit seed.
    STREAM.set(Stream::Local(None));
}

#[inline]
fn with_generator<T>(draw: impl FnOnce(&mut Generator) -> T) -> T {
    STREAM.with_borrow_mut(|stream| match stream {
        Stream::Shared => draw(&mut shared()),
        Stream::Local(cell) => {
            draw(cell.get_or_insert_with(|| Box::new(Generator::from_entropy())))
        }
    })
}

pub(crate) fn seed_shared(generator: Generator) {
    STREAM.with_borrow_mut(|stream| match stream {
        Stream::Shared => *shared() = generator,
        Stream::Local(Some(cell)) => **cell = generator,
        Stream::Local(cell) => *cell = Some(Box::new(generator)),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_random_seed_none() {
    seed_shared(Generator::from_entropy());
}

/// # Safety
/// The seed must be a live tagged Python integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_seed_int(seed: Word) {
    // SAFETY: the compiler roots this Python integer for the call.
    let seed = unsafe { Int::borrow(seed) };
    seed_shared(Generator::from_integer(&seed));
}

/// # Safety
/// The seed must point to a live native string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_seed_str(seed: *const Str) {
    // SAFETY: the compiler roots this string for the call.
    seed_shared(Generator::from_seed_bytes(unsafe { &*seed }.as_bytes()));
}

/// # Safety
/// The seed must point to a live native byte vector.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_seed_bytes(seed: *const Bytes) {
    // SAFETY: the compiler roots these bytes for the call.
    seed_shared(Generator::from_seed_bytes(unsafe { &*seed }));
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_random_float() -> f64 {
    with_generator(Generator::random)
}

fn integer_result(result: Result<BigInt>) -> Word {
    // Random ranges often produce full-word integers. Publish those
    // alongside other scalar results so downstream arithmetic and mapping
    // probes can read them without decoding arbitrary-precision digits.
    finish(
        result.map(|v| {
            let value = match v.to_i128() {
                Some(n) if matches!(n >> 64, 0 | -1) => crate::prefix_words::scalar(n),
                _ => Int::new(v),
            };
            value.into_raw()
        }),
        1,
    )
}

/// # Safety
/// The bit count must be a live tagged Python integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_bits(count: Word) -> Word {
    // SAFETY: the compiler roots this Python integer for the call.
    let count = unsafe { Int::borrow(count) };
    if let Some(bits @ 0..=64) = count.as_small() {
        return crate::prefix_words::scalar(with_generator(|rng| rng.bits64(bits as u32)))
            .into_raw();
    }
    integer_result(random_bits(&count))
}

/// Draw the requested number of bits from the same module generator as random().
pub(crate) fn random_bits(count: &Int) -> Result<BigInt> {
    with_generator(|rng| rng.getrandbits(count))
}

fn sequence_index(length: &BigUint, secure: bool) -> Result<BigUint> {
    if length.is_zero() {
        return Err(Error::new(
            Kind::IndexError,
            "Cannot choose from an empty sequence",
        ));
    }
    if length.bits() >= u64::from(usize::BITS) {
        return Err(Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C ssize_t",
        ));
    }
    if !secure {
        return random_below(length);
    }
    let limit = length.to_u64().expect("sequence length fits Py_ssize_t");
    // The interval [threshold, 2^64) contains an equal number of each residue.
    let threshold = limit.wrapping_neg() % limit;
    loop {
        let draw = getrandom::u64().map_err(|error| super::files::errno_error(error.into()))?;
        if draw >= threshold {
            return Ok(BigUint::from(draw % limit));
        }
    }
}

/// Sample a native sequence index after its length has been checked.
/// # Safety
/// The length must be a live, nonnegative Python integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_choice_index(length: Word) -> Word {
    // SAFETY: the compiler roots the result of len().
    let length = unsafe { Int::borrow(length) };
    if let Some(n) = length.as_small()
        && n > 0
        && isize::try_from(n).is_ok()
    {
        return Int::from(with_generator(|rng| rng.below64(n as u64)) as i64).into_raw();
    }
    integer_result(choice_index(&length, false))
}

/// Draw an unbiased index using the system's cryptographic random source.
/// # Safety
/// The length must be a live, nonnegative Python integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_secrets_choice_index(length: Word) -> Word {
    // SAFETY: the compiler roots the result of len().
    let length = unsafe { Int::borrow(length) };
    integer_result(choice_index(&length, true))
}

/// Draw with the module generator or the system source using the checked Python length.
pub(crate) fn choice_index(length: &Int, secure: bool) -> Result<BigInt> {
    sequence_index(length.big().magnitude(), secure).map(BigInt::from)
}

/// Draw one Fisher-Yates swap at a time so sequence callbacks can draw from the same generator.
pub(crate) fn shuffle_swaps(length: usize) -> impl Iterator<Item = Result<(usize, usize)>> {
    (1..length).rev().map(|i| {
        let j = random_below(&BigUint::from(i + 1))?;
        Ok((
            i,
            j.to_usize()
                .expect("draw is smaller than the sequence length"),
        ))
    })
}

fn shuffle_slice<T>(values: &mut [T]) -> Result<()> {
    for indices in shuffle_swaps(values.len()) {
        let (i, j) = indices?;
        values.swap(i, j);
    }
    Ok(())
}

/// # Safety
/// The caller roots the native integer list throughout the shuffle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_shuffle_int_list(list: *const crate::List) {
    // SAFETY: swapping existing owners cannot invoke user code.
    unsafe {
        (&*list)
            .0
            .with_mut(|values| finish(shuffle_slice(values), ()))
    };
}

/// # Safety
/// The caller roots the native list of tagged elements throughout the shuffle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_shuffle_list(list: *const super::Object) {
    // SAFETY: only the order of owned element slots changes under the exclusive borrow.
    unsafe {
        super::object(list).0.with_mut(|storage| {
            finish(
                storage
                    .sequence_mut()
                    .and_then(|words| shuffle_slice(&mut words.values)),
                (),
            )
        })
    };
}

/// Draw from an inclusive interval of Python integers.
pub(crate) fn randint(start: &BigInt, stop: &BigInt) -> Result<BigInt> {
    if start > stop {
        return Err(Error::new(
            Kind::ValueError,
            format!("empty range in randint({start}, {stop})"),
        ));
    }
    Ok(start + BigInt::from(random_below((stop - start + 1u32).magnitude())?))
}

/// Select from an arithmetic progression without materializing it. A range used
/// as a sequence must fit len(); randrange and randint admit arbitrary widths.
/// Use a native word for ordinary Python ranges. Finish all validation
/// before drawing, so a slow path never consumes part of a random sample.
fn native_progression(start: &Int, stop: &Int, step: &Int, mode: u32) -> Option<Int> {
    if mode > 3 {
        return None;
    }
    let start = start.as_i128()?;
    let stop = stop.as_i128()?;
    let step = if mode == 1 { 1 } else { step.as_i128()? };
    if step == 0 || (mode == 3 && step != 1) {
        return None;
    }
    let count = if mode == 1 {
        stop.checked_sub(start)?.checked_add(1)?
    } else {
        let width = if step > 0 {
            stop.checked_sub(start)?
        } else {
            start.checked_sub(stop)?
        };
        if width <= 0 {
            return None;
        }
        (width - 1) / step.checked_abs()? + 1
    };
    let count = u64::try_from(count).ok()?;
    if count == 0 || (mode == 2 && isize::try_from(count).is_err()) {
        return None;
    }
    // The displacement fits in the checked width. The endpoint is bounded
    // by start and stop, so the multiplication and addition cannot overflow.
    let index = with_generator(|rng| rng.below64(count));
    Some(crate::prefix_words::scalar(
        start + step * i128::from(index),
    ))
}

fn progression(start: &BigInt, stop: &BigInt, step: &BigInt, mode: u32) -> Result<BigInt> {
    if mode == 3 && *step != BigInt::from(1u32) {
        return Err(Error::new(
            Kind::TypeError,
            "Missing a non-None stop argument",
        ));
    }
    if mode == 1 {
        return randint(start, stop);
    }
    let sequence = matches!(mode, 2 | 4);
    if step.is_zero() {
        return Err(Error::new(
            Kind::ValueError,
            if sequence {
                "range() arg 3 must not be zero"
            } else {
                "zero step for randrange()"
            },
        ));
    }
    let (lo, hi) = if step.sign() == Sign::Minus {
        (stop, start)
    } else {
        (start, stop)
    };
    if hi <= lo {
        if sequence {
            return Err(Error::new(
                Kind::IndexError,
                "Cannot choose from an empty sequence",
            ));
        }
        let message = if mode == 3 {
            "empty range for randrange()".to_string()
        } else if *step == BigInt::from(1u32) {
            format!("empty range in randrange({start}, {stop})")
        } else {
            format!("empty range in randrange({start}, {stop}, {step})")
        };
        return Err(Error::new(Kind::ValueError, message));
    }
    let count = (hi - lo - 1u32).magnitude() / step.magnitude() + 1u32;
    let index = if sequence {
        sequence_index(&count, mode == 4)?
    } else {
        random_below(&count)?
    };
    Ok(start + step * BigInt::from(index))
}

/// # Safety
/// The bounds and step must be live Python integers; the mode selects the checked public operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_random_progression(
    start: Word,
    stop: Word,
    step: Word,
    mode: u32,
) -> Word {
    // SAFETY: the compiler roots the three integer operands in source order.
    let (start, stop, step) = unsafe { (Int::borrow(start), Int::borrow(stop), Int::borrow(step)) };
    if let Some(value) = native_progression(&start, &stop, &step, mode) {
        return value.into_raw();
    }
    integer_result(progression(&start.big(), &stop.big(), &step.big(), mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_and_multiword_draws_share_limb_order_and_rejection_counts() {
        let mut actual = Generator::from_key(&[123, 456]);
        let mut expected = Generator::from_key(&[123, 456]);
        for _ in 0..24 {
            for bits in 0..=64 {
                let Ok(value) = expected.bits(bits.into()) else {
                    panic!("word draw failed")
                };
                assert_eq!(actual.bits64(bits), value.to_u64().unwrap());
            }
            for width in 0..64 {
                let power = 1u64 << width;
                for stop in [(power - 1).max(1), power, power + 1, u64::MAX] {
                    let Ok(value) = expected.below(&stop.into()) else {
                        panic!("bounded draw failed")
                    };
                    assert_eq!(actual.below64(stop), value.to_u64().unwrap());
                }
            }
            assert_eq!(actual.random().to_bits(), expected.random().to_bits());
        }
    }

    #[test]
    fn module_draws_share_state_across_entry_points() {
        std::thread::spawn(|| {
            imre_random_single_thread();
            for key in [7, 0, 11, 7] {
                seed_shared(Generator::from_key(&[key]));
                let mut expected = Generator::from_key(&[key]);
                let stop = BigUint::from(77u32);
                for i in 0..500 {
                    assert_eq!(imre_random_float().to_bits(), expected.random().to_bits());
                    let (Ok(actual), Ok(next)) = (random_below(&stop), expected.below(&stop))
                    else {
                        panic!("bounded draw failed");
                    };
                    assert_eq!(actual, next);
                    if i % 2 == 0 {
                        assert_eq!(with_generator(Generator::word), expected.word());
                    }
                }
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn paired_draws_cross_refills_at_the_same_word_as_cpython() {
        // random.Random(741), one getrandbits(32), then random(). The
        // first refill after seeding splits a pair between two states.
        let mut generator = Generator::from_key(&[741]);
        assert_eq!(generator.word(), 948_498_908);
        let expected = [
            (0, 0x3fea_a0af_6e1a_8123),
            (310, 0x3fe8_c25b_f93f_7eaf),
            (311, 0x3fdc_0b83_83fa_04a2),
            (312, 0x3fb4_ba5b_9806_53b0),
            (622, 0x3fe8_8413_03c3_f703),
            (623, 0x3fbf_6c00_7ec7_84c0),
            (624, 0x3f94_1d35_98e5_3a60),
            (935, 0x3fde_74d9_2012_73a2),
            (936, 0x3fed_ed8d_1865_e0d8),
            (1247, 0x3fc3_ba0b_29d8_5a10),
            (1248, 0x3fba_3580_5783_1230),
            (1250, 0x3fe6_4043_1a1e_8be8),
        ];
        let mut next = 0;
        for (index, bits) in expected {
            for _ in next..index {
                generator.random();
            }
            assert_eq!(generator.random().to_bits(), bits, "draw {index}");
            next = index + 1;
        }
    }
}
