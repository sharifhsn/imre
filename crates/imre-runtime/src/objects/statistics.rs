//! Reductions of homogeneous native lists. Inputs are borrowed without
//! callbacks. Only a result with a data-dependent type needs a scalar view.
use crate::Word;
mod exact;
mod ordered;

use super::exceptions::{Error, Kind, Result, finish};
use super::math_reductions::Sum;
use super::words::WordKind;
use super::{Object, object};
use crate::{Int, List, floats};
use imre_ast::statistics::Statistic::{self, *};

fn error(message: &'static str) -> Error {
    Error::new(Kind::StatisticsError, message)
}

fn boxed_int(x: &Int) -> Word {
    // SAFETY: the borrowed integer stays live while the scalar acquires it.
    unsafe { super::boxed_values::imre_box_value(2, x.0) as Word }
}

fn boxed_float(x: f64) -> Word {
    // SAFETY: floats are immediate binary64 words.
    unsafe { super::boxed_values::imre_box_value(7, x.to_bits() as Word) as Word }
}

#[derive(Clone, Copy)]
enum Data<'a> {
    Ints(&'a [Int]),
    Floats(&'a [Word]),
}

impl Data<'_> {
    fn len(self) -> usize {
        match self {
            Self::Ints(xs) => xs.len(),
            Self::Floats(xs) => xs.len(),
        }
    }

    fn float(self, i: usize) -> Result<f64> {
        match self {
            Self::Ints(xs) => floats::int_to_float(&xs[i]),
            Self::Floats(xs) => Ok(f64::from_bits(xs[i] as u64)),
        }
    }

    fn fmean(self) -> Result<f64> {
        if self.len() == 0 {
            return Err(error("fmean requires at least one data point"));
        }
        let mut sum = Sum::default();
        for i in 0..self.len() {
            sum.add(self.float(i)?)?;
        }
        Ok(sum.finish()? / self.len() as f64)
    }

    fn geometric_mean(self) -> Result<f64> {
        if self.len() == 0 {
            return Err(error("Must have a non-empty dataset"));
        }
        let mut sum = Sum::default();
        let mut zero = false;
        for i in 0..self.len() {
            let x = match self {
                Self::Ints(xs) if xs[i].cmp(&Int::from(0)).is_gt() => {
                    sum.add(floats::int_logarithm(&xs[i], f64::ln)?)?;
                    continue;
                }
                _ => self.float(i)?,
            };
            if x < 0.0 {
                let (kind, word, repr) = match self {
                    Self::Ints(xs) => (2, xs[i].0, xs[i].big().to_string()),
                    Self::Floats(xs) => (7, xs[i], floats::render(x).into()),
                };
                // SAFETY: the input roots this element with the indicated layout.
                return Err(Error::negative_geometric_input(
                    unsafe { WordKind::new(kind).acquire(word) },
                    repr,
                ));
            }
            if x == 0.0 {
                zero = true;
            } else {
                sum.add(x.ln())?;
            }
        }
        let total = sum.finish()?;
        if zero {
            return Ok(if total.is_finite() { 0.0 } else { f64::NAN });
        }
        let result = (total / self.len() as f64).exp();
        if result.is_infinite() && total.is_finite() {
            Err(Error::new(Kind::OverflowError, "math range error"))
        } else {
            Ok(result)
        }
    }

    fn reduce(self, op: Statistic, extra: Word) -> Result<Word> {
        match op {
            Mean | Variance | PVariance | Stdev | PStdev => exact::moment(self, op),
            HarmonicMean => exact::harmonic(self),
            FMean => Ok(self.fmean()?.to_bits() as Word),
            GeometricMean => Ok(self.geometric_mean()?.to_bits() as Word),
            _ => ordered::numeric(self, op, extra),
        }
    }
}

fn paired(op: Statistic, left: Data<'_>, right: Data<'_>) -> Result<Word> {
    let n = left.len();
    if n != right.len() {
        return Err(error(if op == Correlation {
            "correlation requires that both inputs have same number of data points"
        } else {
            "covariance requires that both inputs have same number of data points"
        }));
    }
    if n < 2 {
        return Err(error(if op == Correlation {
            "correlation requires at least two data points"
        } else {
            "covariance requires at least two data points"
        }));
    }
    let center = |data: Data<'_>| -> Result<Vec<f64>> {
        let mean = data.fmean()?;
        (0..n).map(|i| Ok(data.float(i)? - mean)).collect()
    };
    let (x, y) = (center(left)?, center(right)?);
    use super::sumprod::dot;
    let xy = dot(&x, &y)?;
    let denominator = if op == Correlation {
        sqrtprod(dot(&x, &x)?, dot(&y, &y)?)?
    } else {
        (n - 1) as f64
    };
    if denominator == 0.0 {
        return Err(error("at least one of the inputs is constant"));
    }
    Ok((xy / denominator).to_bits() as Word)
}

// Scaling and differential correction from CPython 3.14 statistics._sqrtprod.
fn sqrtprod(x: f64, y: f64) -> Result<f64> {
    let h = (x * y).sqrt();
    let scale = if h.is_infinite() && x.is_finite() && y.is_finite() {
        2f64.powi(-512)
    } else if h == 0.0 && x != 0.0 && y != 0.0 {
        2f64.powi(537)
    } else if h.is_finite() && h != 0.0 {
        return Ok(h + super::sumprod::dot(&[x, h], &[y, -h])? / (2.0 * h));
    } else {
        return Ok(h);
    };
    Ok(sqrtprod(scale * x, scale * y)? / scale)
}

/// # Safety
/// The caller roots a homogeneous list of the given element kind. The
/// checked operation determines the second operand and the result layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_statistic(
    op: Statistic,
    data: *const Object,
    kind: u32,
    extra: Word,
) -> Word {
    use Data::*;
    // SAFETY: checked arguments have the indicated layouts. Alias-aware
    // borrows end before publishing an error or transferring the result.
    let result = unsafe {
        match (op, kind) {
            (Covariance | Correlation, 2) => (*data.cast::<List>())
                .0
                .with_pair(&(*(extra as *const List)).0, |x, y| {
                    paired(op, Ints(x), Ints(y))
                }),
            (Covariance | Correlation, 7) => {
                object(data)
                    .0
                    .with_pair(&object(extra as *const Object).0, |x, y| {
                        paired(
                            op,
                            Floats(&x.sequence()?.values),
                            Floats(&y.sequence()?.values),
                        )
                    })
            }
            (_, 2) => (*data.cast::<List>()).0.with(|x| Ints(x).reduce(op, extra)),
            (_, 7) => object(data)
                .0
                .with(|x| Floats(&x.sequence()?.values).reduce(op, extra)),
            (Mode | Multimode, 3) => object(data)
                .0
                .with(|x| ordered::string_modes(x.sequence()?, op)),
            _ => unreachable!("checked statistics input"),
        }
    };
    finish(result, 0)
}

/// Reduce a forward, contiguous slice without allocating its temporary list.
///
/// # Safety
/// The list is rooted and contains binary64 words. Both bounds are rooted
/// integers or omitted. Only the checked unary moment operations are valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sliced_moment(
    op: Statistic,
    data: *const Object,
    start: Word,
    stop: Word,
) -> Word {
    debug_assert!(matches!(
        op,
        Mean | FMean | Stdev | PStdev | Variance | PVariance
    ));
    // SAFETY: both bounds have already been evaluated. The checked reduction
    // cannot reenter Python, return an alias or change the list.
    let result = unsafe {
        object(data).0.with(|storage| {
            let values = &storage.sequence()?.values;
            Data::Floats(super::sequences::contiguous_slice(values, start, stop)).reduce(op, 0)
        })
    };
    finish(result, 0)
}
