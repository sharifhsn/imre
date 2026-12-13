//! Accurate float reductions. The partials and scaled norm follow the
//! algorithms in CPython 3.14's Modules/mathmodule.c.
use super::exceptions::{Error, Kind, Result, finish};
use super::{Object, Storage, StorageCell, object, records, words::Words};
use crate::Word;
use crate::{Int, List, ObjectOwner, floats::int_to_float};
use smallvec::SmallVec;

/// Nonoverlapping residuals ordered by magnitude. Track infinity separately
/// so an intervening NaN cannot mask opposite infinities.
#[derive(Default)]
pub(super) struct Sum {
    parts: Vec<f64>,
    infinity: f64,
    special: f64,
}

/// For |a| >= |b| the rounding error can be recovered with two subtractions.
fn fast_sum(a: f64, b: f64) -> (f64, f64) {
    let rounded = a + b;
    (rounded, b - (rounded - a))
}

impl Sum {
    pub(super) fn add(&mut self, mut x: f64) -> Result<()> {
        if !x.is_finite() {
            self.special += x;
            if x.is_infinite() {
                self.infinity += x;
            }
            self.parts.clear();
            return Ok(());
        }
        let mut kept = 0;
        for i in 0..self.parts.len() {
            let mut y = self.parts[i];
            if y.abs() > x.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let (hi, lo) = fast_sum(x, y);
            if lo != 0.0 {
                self.parts[kept] = lo;
                kept += 1;
            }
            x = hi;
        }
        if !x.is_finite() {
            return Err(Error::new(
                Kind::OverflowError,
                "intermediate overflow in fsum",
            ));
        }
        self.parts.truncate(kept);
        if x != 0.0 {
            self.parts.try_reserve(1).map_err(|_| Error::allocation())?;
            self.parts.push(x);
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<f64> {
        if self.infinity.is_nan() {
            return Err(Error::new(Kind::ValueError, "-inf + inf in fsum"));
        }
        if self.special != 0.0 {
            return Ok(self.special);
        }
        let mut parts = self.parts.iter().rev();
        let mut total = parts.next().copied().unwrap_or(0.0);
        while let Some(&x) = parts.next() {
            let (hi, lo) = fast_sum(total, x);
            total = hi;
            if lo != 0.0 {
                // In a tie the sign of the next residual breaks it.
                if parts
                    .next()
                    .is_some_and(|p| p.is_sign_negative() == lo.is_sign_negative())
                    && (hi + 2.0 * lo) - hi == 2.0 * lo
                {
                    total += 2.0 * lo;
                }
                break;
            }
        }
        Ok(total)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_fsum_new() -> *const Object {
    let value = Object(StorageCell::new(Storage::FloatSum(Sum::default())));
    finish(
        ObjectOwner::try_new(value)
            .map(ObjectOwner::into_raw)
            .map_err(|_| Error::allocation()),
        std::ptr::null(),
    )
}

/// # Safety
/// The caller owns a private accumulator created by imre_fsum_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_fsum_add(sum: *const Object, value: f64) {
    // SAFETY: no other reference to the accumulator can be live.
    let result = unsafe {
        object(sum).0.with_mut(|s| match s {
            Storage::FloatSum(sum) => sum.add(value),
            _ => unreachable!(),
        })
    };
    finish(result, ())
}

/// # Safety
/// The caller owns a private accumulator created by imre_fsum_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_fsum_finish(sum: *const Object) -> f64 {
    // SAFETY: the accumulator stays rooted and finishing calls no user code.
    let result = unsafe {
        object(sum).0.with(|s| match s {
            Storage::FloatSum(sum) => sum.finish(),
            _ => unreachable!(),
        })
    };
    finish(result, 0.0)
}

/// Scale coordinates to avoid overflow and retain the residuals of
/// multiplication and addition to correct the final square root.
fn norm(coords: &[f64]) -> f64 {
    let max = coords.iter().fold(0.0_f64, |max, x| max.max(x.abs()));
    if max.is_infinite() {
        return max;
    }
    if coords.iter().any(|x| x.is_nan()) {
        return f64::NAN;
    }
    if max == 0.0 || coords.len() == 1 {
        return max;
    }
    // Lift a subnormal maximum into the normal range before choosing the
    // power-of-two multiplier that puts the largest magnitude in [0.5, 1).
    let unit = if max.is_subnormal() {
        f64::MIN_POSITIVE
    } else {
        1.0
    };
    let exponent = ((max / unit).to_bits() >> 52) as i32 - 1022;
    let scale = if exponent >= 1023 {
        f64::from_bits(1 << (1074 - exponent))
    } else {
        f64::from_bits(((1023 - exponent) as u64) << 52)
    };
    let (mut total, mut products, mut additions) = (1.0, 0.0, 0.0);
    let mut accumulate = |x: f64, y: f64| {
        let product = x * y;
        products += x.mul_add(y, -product);
        let (hi, lo) = fast_sum(total, product);
        total = hi;
        additions += lo;
        total - 1.0 + (products + additions)
    };
    let mut squared = 0.0;
    for x in coords {
        let x = (x / unit) * scale;
        squared = accumulate(x, x);
    }
    let h = squared.sqrt();
    let residual = accumulate(-h, h);
    (h + residual / (2.0 * h)) / scale * unit
}

/// # Safety
/// The coordinates are a live array of n native doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_hypot(coords: *const f64, n: Word) -> f64 {
    // SAFETY: the caller initialized every element before this call.
    norm(unsafe { std::slice::from_raw_parts(coords, crate::usize_of(n)) })
}

#[derive(Clone, Copy)]
enum Point<'a> {
    Ints(&'a [Int]),
    List(&'a Words),
    Tuple(&'a [Word], &'a [u32]),
}

impl Point<'_> {
    fn len(self) -> usize {
        match self {
            Self::Ints(v) => v.len(),
            Self::List(v) => v.values.len(),
            Self::Tuple(v, _) => v.len(),
        }
    }

    fn number(self, index: usize) -> Result<f64> {
        let (word, kind) = match self {
            Self::Ints(v) => return int_to_float(&v[index]),
            Self::List(v) => (v.values[index], v.kind.raw()),
            Self::Tuple(v, kinds) => (v[index], kinds[index]),
        };
        match kind {
            1 => Ok(word as f64),
            // SAFETY: the numeric record roots the exact integer in this slot.
            2 => unsafe { int_to_float(&Int::borrow(word)) },
            7 => Ok(f64::from_bits(word as u64)),
            _ => unreachable!("numeric fields only"),
        }
    }
}

/// Borrow a numeric sequence for a reduction that cannot invoke user code.
unsafe fn with_point(
    value: *const Word,
    kind: u32,
    read: impl FnOnce(Point<'_>) -> Result<f64>,
) -> Result<f64> {
    // SAFETY: the checked caller supplies a matching rooted list or tuple.
    // The bare scalar tuple fields each occupy a full word.
    unsafe {
        match kind {
            4 => (*value.cast::<List>()).0.with(|v| read(Point::Ints(v))),
            5 => object(value.cast())
                .0
                .with(|s| read(Point::List(s.sequence()?))),
            6 => {
                let desc = records::descriptor(value);
                if desc.length == 0 {
                    return read(Point::Tuple(&[], &[]));
                }
                read(Point::Tuple(
                    std::slice::from_raw_parts(value, desc.len()),
                    std::slice::from_raw_parts(desc.kinds, desc.len()),
                ))
            }
            _ => unreachable!(),
        }
    }
}

/// # Safety
/// The caller roots a list or tuple of numeric scalars with the given word kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_fsum(value: *const Word, kind: u32) -> f64 {
    // SAFETY: the reduction only converts exact scalars and cannot reenter.
    let result = unsafe {
        with_point(value, kind, |point| {
            let mut sum = Sum::default();
            for i in 0..point.len() {
                sum.add(point.number(i)?)?;
            }
            sum.finish()
        })
    };
    finish(result, 0.0)
}

fn distance(left: Point<'_>, right: Option<Point<'_>>) -> Result<f64> {
    if right.is_some_and(|v| v.len() != left.len()) {
        return Err(Error::new(
            Kind::ValueError,
            "both points must have the same number of dimensions",
        ));
    }
    let mut coords = SmallVec::<[f64; 16]>::new();
    coords
        .try_reserve(left.len())
        .map_err(|_| Error::allocation())?;
    for i in 0..left.len() {
        let x = left.number(i)?;
        coords.push(if let Some(y) = right {
            x - y.number(i)?
        } else {
            x
        });
    }
    Ok(norm(&coords))
}

/// # Safety
/// Both operands are rooted numeric lists or tuples with matching word kinds.
/// A null right operand requests the norm of the left (starred hypot).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dist(left: *const Word, lk: u32, right: *const Word, rk: u32) -> f64 {
    // SAFETY: only distinct sequences are borrowed simultaneously. Conversion
    // of numbers has no callbacks, even on integer overflow.
    let result = unsafe {
        with_point(left, lk, |a| {
            if right.is_null() {
                distance(a, None)
            } else if left == right {
                distance(a, Some(a))
            } else {
                with_point(right, rk, |b| distance(a, Some(b)))
            }
        })
    };
    finish(result, 0.0)
}
