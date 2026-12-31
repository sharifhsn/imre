//! Exact sums and sums of squares. Binary64 values have a common
//! denominator 2^1074; their squares fit in 4196 numerator bits.
use super::*;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Zero};

// Each lane receives at most 64 bits per sample. A native list has
// fewer than 2^60 samples, so signed 128-bit totals cannot overflow.
struct Lanes([i128; 66]);

impl Lanes {
    fn new() -> Self {
        Self([0; 66])
    }

    fn add(&mut self, x: u128, shift: usize, sign: i128) {
        let lane = shift / 64;
        let bits = shift % 64;
        let shifted = x << bits;
        self.0[lane] += sign * i128::from(shifted as u64);
        self.0[lane + 1] += sign * i128::from((shifted >> 64) as u64);
        if bits != 0 {
            self.0[lane + 2] += sign * (x >> (128 - bits)) as i128;
        }
    }

    fn total(&self) -> BigInt {
        let mut n = BigInt::zero();
        for (i, &v) in self.0.iter().enumerate() {
            if v != 0 {
                n += BigInt::from(v) << (64 * i);
            }
        }
        n
    }
}

fn parts(x: f64) -> (u128, usize) {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 2047) as usize;
    let mantissa = (bits & ((1 << 52) - 1)) | (u64::from(exponent != 0) << 52);
    (u128::from(mantissa), exponent.saturating_sub(1))
}

fn ratio(n: BigInt, d: BigInt) -> Result<f64> {
    floats::ratio(&Int::new(n), &Int::new(d))
}

// CPython statistics._float_sqrt_of_frac. Round the square root to
// odd before dividing, avoiding a second rounding at halfway points.
fn sqrt_ratio(mut n: BigInt, mut d: BigInt) -> Result<f64> {
    if n.is_zero() {
        return Ok(0.0);
    }
    let shift = (n.bits() as i64 - d.bits() as i64 - 109).div_euclid(2);
    if shift >= 0 {
        d <<= 2 * shift as usize;
    } else {
        n <<= 2 * (-shift) as usize;
    }
    let mut root = (&n / &d).sqrt();
    if &root * &root * d != n {
        root |= BigInt::one();
    }
    if shift >= 0 {
        ratio(root << shift as usize, BigInt::one())
    } else {
        ratio(root, BigInt::one() << (-shift) as usize)
    }
}

/// Small fixed-point samples (integers, prices and binary fractions) don't
/// require the general 2^-1074 lanes. The round trip checks every bit, so
/// an inexact conversion, infinity or NaN restarts the untouched wide path.
/// The caller has already checked the sample size required by the statistic.
fn short_moment(xs: &[Word], op: Statistic) -> Option<f64> {
    const SCALE: f64 = 65536.0;
    if xs.len() >= 512 || !matches!(op, Mean | Stdev | PStdev) {
        return None;
    }
    // |x| < 2^51 and count < 2^9 imply |sum| < 2^60 and
    // count * sum_squares < 2^120. No partial sum can overflow.
    let mut sum = 0i64;
    let mut squares = 0i128;
    for &word in xs {
        let scaled = f64::from_bits(word as u64) * SCALE;
        let x = scaled as i64;
        if x.unsigned_abs() >= 1 << 51 || x as f64 != scaled {
            return None;
        }
        sum += x;
        if op != Mean {
            squares += i128::from(x) * i128::from(x);
        }
    }
    if op == Mean {
        // Both operands of the binary64 division must be exact.
        return (sum.unsigned_abs() <= 1 << 53).then_some(sum as f64 / (xs.len() as f64 * SCALE));
    }
    let count = xs.len();
    let n = (squares * count as i128 - i128::from(sum).pow(2)) as u128;
    if n == 0 {
        return Some(0.0);
    }
    let d = (count * (count - usize::from(op == Stdev))) as u128;
    // Same round-to-odd step as sqrt_ratio, before removing the scale.
    // n/d < 2^103 so this always shifts the numerator left. Its new
    // length is at most bits(d) + 110 <= 128, even when n is odd.
    let shift = (109 + d.ilog2() - n.ilog2()).div_ceil(2);
    let numerator = n << (2 * shift);
    let mut root = (numerator / d).isqrt();
    if root * root * d != numerator {
        root |= 1;
    }
    Some(root as f64 / (SCALE * (1u64 << shift) as f64))
}

pub(super) fn moment(data: Data<'_>, op: Statistic) -> Result<Word> {
    let count = data.len();
    let sample = matches!(op, Variance | Stdev);
    if count <= usize::from(sample) {
        return Err(error(match op {
            Mean => "mean requires at least one data point",
            Variance => "variance requires at least two data points",
            PVariance => "pvariance requires at least one data point",
            Stdev => "stdev requires at least two data points",
            PStdev => "pstdev requires at least one data point",
            _ => unreachable!(),
        }));
    }
    if let Data::Floats(xs) = data
        && let Some(value) = short_moment(xs, op)
    {
        return Ok(value.to_bits() as Word);
    }
    wide_moment(data, op)
}

fn wide_moment(data: Data<'_>, op: Statistic) -> Result<Word> {
    let count = data.len();
    let sample = matches!(op, Variance | Stdev);
    let std = matches!(op, Stdev | PStdev);
    let (sx, sxx, scale) = match data {
        Data::Ints(xs) => {
            let (mut sx, mut sxx) = (BigInt::zero(), BigInt::zero());
            let (mut xsum, mut xxsum) = (0i128, 0u128);
            for x in xs {
                if let Some(small) = x.as_small() {
                    let x = i128::from(small);
                    xsum += x;
                    if op != Mean {
                        let square = (x * x) as u128;
                        if let Some(total) = xxsum.checked_add(square) {
                            xxsum = total;
                        } else {
                            sxx += xxsum;
                            xxsum = square;
                        }
                    }
                } else {
                    let big = x.big();
                    sx += big.as_ref();
                    if op != Mean {
                        sxx += big.as_ref() * big.as_ref();
                    }
                }
            }
            (sx + xsum, sxx + xxsum, 0usize)
        }
        Data::Floats(xs) => {
            let (mut sx, mut sxx) = (Lanes::new(), Lanes::new());
            let mut special = 0.0;
            for &word in xs {
                let f = f64::from_bits(word as u64);
                if !f.is_finite() {
                    special += f;
                    continue;
                }
                let (x, shift) = parts(f);
                sx.add(x, shift, if f < 0.0 { -1 } else { 1 });
                if op != Mean {
                    sxx.add(x * x, 2 * shift, 1);
                }
            }
            if !special.is_finite() {
                if std {
                    return Err(Error::new(
                        Kind::ValueError,
                        "inf or nan encountered in data",
                    ));
                }
                return Ok(special.to_bits() as Word);
            }
            (sx.total(), sxx.total(), 1074)
        }
    };
    let (n, d) = if op == Mean {
        (sx, BigInt::from(count) << scale)
    } else {
        (
            count * sxx - &sx * &sx,
            (BigInt::from(count) * (count - usize::from(sample))) << (2 * scale),
        )
    };
    if std {
        return Ok(sqrt_ratio(n, d)?.to_bits() as Word);
    }
    if matches!(data, Data::Ints(_)) {
        let (q, r) = n.div_rem(&d);
        if r.is_zero() {
            return Ok(boxed_int(&Int::new(q)));
        }
        return Ok(boxed_float(ratio(n, d)?));
    }
    Ok(ratio(n, d)?.to_bits() as Word)
}

pub(super) fn harmonic(data: Data<'_>) -> Result<Word> {
    let len = data.len();
    if len == 0 {
        return Err(error("harmonic_mean requires at least one data point"));
    }
    let mut total = Lanes::new();
    let mut special = 0.0;
    let negative = || error("harmonic mean does not support negative values");
    for i in 0..len {
        let reciprocal = match data {
            Data::Ints(xs) => {
                let x = &xs[i];
                if x.cmp(&Int::from(0)).is_lt() {
                    return Err(negative());
                }
                if len == 1 || x.as_small() == Some(0) {
                    return Ok(boxed_int(x));
                }
                floats::ratio(&Int::from(1), x)?
            }
            Data::Floats(_) => {
                let x = data.float(i)?;
                if x < 0.0 {
                    return Err(negative());
                }
                if len == 1 {
                    return Ok(boxed_float(x));
                }
                if x == 0.0 {
                    return Ok(boxed_int(&Int::from(0)));
                }
                1.0 / x
            }
        };
        if reciprocal.is_finite() {
            let (m, shift) = parts(reciprocal);
            total.add(m, shift, 1);
        } else {
            special += reciprocal;
        }
    }
    if !special.is_finite() {
        return Ok(boxed_float(len as f64 / special));
    }
    let d = total.total();
    if d.is_zero() {
        return Err(error("Weighted sum must be positive"));
    }
    Ok(boxed_float(ratio(BigInt::from(len) << 1074, d)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_binary_fractions_match_full_exact_moments() {
        let mut xs = Vec::new();
        let mut state = 23u64;
        for size in 1..=511 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let value = ((state as i64) >> 14) as f64 / 65536.0;
            xs.push(value.to_bits() as Word);
            for op in [Mean, Stdev, PStdev] {
                if size == 1 && op == Stdev {
                    continue;
                }
                if let Some(value) = short_moment(&xs, op) {
                    let reference = wide_moment(Data::Floats(&xs), op).ok().unwrap();
                    assert_eq!(value.to_bits() as Word, reference);
                } else {
                    assert!(op == Mean);
                }
            }
        }
        let one = 1.0_f64.to_bits() as Word;
        let unit = (1.0_f64 / 65536.0).to_bits() as Word;
        let mut close = [one; 511];
        close[7] = unit;
        for values in [&[0, unit][..], &close, &[one, one], &[0, one, one]] {
            for op in [Mean, Stdev, PStdev] {
                let value = short_moment(values, op).unwrap();
                assert_eq!(
                    value.to_bits() as Word,
                    wide_moment(Data::Floats(values), op).ok().unwrap()
                );
            }
        }
        for value in [
            f64::INFINITY,
            f64::NAN,
            f64::MIN_POSITIVE,
            0.1,
            2.0f64.powi(35),
        ] {
            assert!(short_moment(&[one, value.to_bits() as Word], Stdev).is_none());
        }
        assert!(short_moment(&[one; 512], PStdev).is_none());
    }
}
