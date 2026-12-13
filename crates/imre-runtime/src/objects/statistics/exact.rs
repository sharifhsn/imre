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

pub(super) fn moment(data: Data<'_>, op: Statistic) -> Result<usize> {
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
                return Ok(special.to_bits() as usize);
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
        return Ok(sqrt_ratio(n, d)?.to_bits() as usize);
    }
    if matches!(data, Data::Ints(_)) {
        let (q, r) = n.div_rem(&d);
        if r.is_zero() {
            return Ok(boxed_int(&Int::new(q)));
        }
        return Ok(boxed_float(ratio(n, d)?));
    }
    Ok(ratio(n, d)?.to_bits() as usize)
}

pub(super) fn harmonic(data: Data<'_>) -> Result<usize> {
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
