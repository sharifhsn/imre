//! Python sum over native lists of floats and lists of boxed scalars.
//! Integer prefixes stay exact. As in CPython 3.14, a prefix that leaves
//! the machine-integer path before the first float uses ordinary addition.

use super::exceptions::{Error, Kind, Result, finish, word_type_name};
use super::{Object, Word, boxed_values, object};
use crate::Int;

enum Number {
    Int(Int),
    Float(f64),
}

enum Total {
    Integer(Int, bool),
    Real {
        high: f64,
        low: f64,
        compensate: bool,
    },
}

impl Total {
    fn zero() -> Self {
        Self::Integer(Int::from(0), true)
    }

    fn integer(self, value: &Int) -> Result<Self> {
        if let Self::Integer(n, fast) = self {
            let result = n.add(value);
            let fast = fast
                && value
                    .to_i64()
                    .is_some_and(|n| std::ffi::c_long::try_from(n).is_ok())
                && result.to_i64().is_some_and(|n| isize::try_from(n).is_ok());
            Ok(Self::Integer(result, fast))
        } else {
            self.float(crate::floats::int_to_float(value)?)
        }
    }

    fn float(self, value: f64) -> Result<Self> {
        let (high, mut low, compensate) = match self {
            Self::Integer(n, compensate) => {
                return Ok(Self::Real {
                    high: crate::floats::int_to_float(&n)? + value,
                    low: 0.0,
                    compensate,
                });
            }
            Self::Real {
                high,
                low,
                compensate,
            } => (high, low, compensate),
        };
        let next = high + value;
        if compensate {
            // Neumaier summation keeps the low-order part of the larger
            // input before adding the smaller one. Do not reassociate.
            low += if high.abs() >= value.abs() {
                (high - next) + value
            } else {
                (value - next) + high
            };
        }
        Ok(Self::Real {
            high: next,
            low,
            compensate,
        })
    }

    fn result(self) -> Number {
        match self {
            Self::Integer(n, _) => Number::Int(n),
            Self::Real { high, low, .. } => Number::Float(if low != 0.0 && low.is_finite() {
                high + low
            } else {
                high
            }),
        }
    }
}

/// # Safety
/// The source is a rooted word list containing exact floats or boxed
/// scalars. No callback is made while its storage is borrowed.
unsafe fn reduce(source: *const Object) -> Result<Total> {
    // SAFETY: the caller retains the sequence throughout the reduction.
    let list = unsafe { object(source) };
    let sum_words = |storage: &super::Storage| {
        let words = storage.sequence()?;
        let mut sum = Total::zero();
        for &word in &words.values {
            // SAFETY: the list owns every word with the given representation.
            let (kind, value) = unsafe { boxed_values::concrete(words.kind, word) };
            sum = match kind.raw() {
                1 => sum.integer(&Int::from(value as i64))?,
                2 => {
                    // SAFETY: the exact integer stays rooted by the boxed input.
                    let n = unsafe { Int::borrow(value) };
                    sum.integer(&n)?
                }
                7 => sum.float(f64::from_bits(value as u64))?,
                _ => {
                    let left = match sum {
                        Total::Integer(..) => "int",
                        Total::Real { .. } => "float",
                    };
                    // SAFETY: the concrete word is still rooted by the sequence.
                    let right = unsafe { word_type_name(kind, value) };
                    return Err(Error::new(
                        Kind::TypeError,
                        format!("unsupported operand type(s) for +: '{left}' and '{right}'"),
                    ));
                }
            };
        }
        Ok(sum)
    };
    // SAFETY: the owner stays live and the reduction only borrows
    // concrete scalars. No operation can mutate the native list.
    unsafe { list.0.with(sum_words) }
}

/// # Safety
/// The argument is a rooted native list of floats or boxed scalar values.
/// On success the caller owns the boxed integer or floating-point result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sum_number_list(source: *const Object) -> *const Object {
    // SAFETY: the input has the layout required by reduce. Retain the
    // concrete result in a new view before dropping the local owner.
    let result = unsafe {
        reduce(source).map(|sum| match sum.result() {
            Number::Float(f) => boxed_values::imre_box_value(7, f.to_bits() as Word),
            Number::Int(n) => boxed_values::imre_box_value(2, n.0),
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller proves the rooted float list is nonempty.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sum_float_list(source: *const Object) -> f64 {
    // SAFETY: the checked caller supplies a rooted native float list.
    let result = unsafe { reduce(source) };
    finish(
        result.map(|sum| match sum.result() {
            Number::Float(f) => f,
            Number::Int(_) => unreachable!(),
        }),
        0.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compensation_respects_type_transitions_and_nonfinite_totals() {
        let sum = |mut total: Total, xs: &[f64]| {
            for &x in xs {
                total = total.float(x).ok().unwrap();
            }
            match total.result() {
                Number::Float(f) => f,
                Number::Int(_) => panic!("expected float"),
            }
        };
        let values = [1e20, 1.0, -1e20];
        assert_eq!(sum(Total::zero(), &values), 1.0);
        let big = Int::from(i64::MAX);
        let overflow = Total::zero()
            .integer(&big)
            .ok()
            .unwrap()
            .integer(&Int::from(1))
            .ok()
            .unwrap()
            .integer(&Int::from(i64::MIN))
            .ok()
            .unwrap();
        assert_eq!(sum(overflow, &values), 0.0);
        assert_eq!(sum(Total::zero(), &[f64::MAX, f64::MAX]), f64::INFINITY);
        assert!(sum(Total::zero(), &[f64::INFINITY, f64::NEG_INFINITY]).is_nan());
        assert!(matches!(Total::zero().result(), Number::Int(_)));
    }
}
