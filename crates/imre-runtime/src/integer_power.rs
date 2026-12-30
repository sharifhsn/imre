//! Python exponentiation with integer exponents, including modular inverses for negative powers.
use crate::Word;

use super::*;
use num_integer::Integer;
use num_traits::Pow;

/// # Safety
/// Both arguments borrow live integers; the compiler has proved a nonnegative exponent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_pow(base: Word, exponent: Word) -> Word {
    // SAFETY: the generated call roots both handles until it returns.
    let (base, exponent) = unsafe { (Int::borrow(base), Int::borrow(exponent)) };
    finish(power(&base, &exponent).map(Int::into_raw), 1)
}

/// Raises an integer to a nonnegative exponent of arbitrary size.
pub(super) fn power(base: &Int, exponent: &Int) -> Result<Int> {
    let (base, exponent) = (base.big(), exponent.big());
    debug_assert!(!exponent.is_negative());
    // Even the lower bound on the bit count must fit the native integer storage.
    // Zero and +/-1 have bounded results for arbitrarily large exponents.
    if base.bits() > 1
        && exponent
            .to_u64()
            .is_none_or(|n| n > (i64::MAX as u64 - 1) / (base.bits() - 1))
    {
        return Err(Error::new(
            Kind::OverflowError,
            "too many digits in integer",
        ));
    }
    Ok(Int::new(Pow::pow(base.as_ref(), exponent.magnitude())))
}

/// # Safety
/// Both arguments borrow live integers; the compiler has proved a negative exponent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_negative_pow(base: Word, exponent: Word) -> f64 {
    // SAFETY: both arguments remain live across the conversion.
    let (base, exponent) = unsafe { (Int::borrow(base), Int::borrow(exponent)) };
    finish(
        floats::int_to_float(&base).and_then(|base| float_power(base, &exponent)),
        0.0,
    )
}

/// # Safety
/// The exponent borrows a live integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_integer_pow(base: f64, exponent: Word) -> f64 {
    // SAFETY: the generated caller roots the integer across conversion.
    let exponent = unsafe { Int::borrow(exponent) };
    finish(float_power(base, &exponent), 0.0)
}

fn float_power(base: f64, exponent: &Int) -> Result<f64> {
    // Python converts even for trivial bases, and determines parity after
    // rounding the exponent to binary64. Odd integers above 2**53 round to even.
    finite_power(base, floats::int_to_float(exponent)?)
}

/// The frontend ruled out a complex result and an infinite exponent.
#[unsafe(no_mangle)]
pub extern "C" fn imre_nonnegative_pow(base: f64, exponent: f64) -> f64 {
    finish(finite_power(base, exponent), 0.0)
}

fn finite_power(base: f64, exponent: f64) -> Result<f64> {
    if base.is_nan() && exponent != 0.0 {
        return Ok(base);
    }
    if base == 0.0 && exponent < 0.0 {
        return Err(Error::new(
            Kind::ZeroDivisionError,
            "zero to a negative power",
        ));
    }
    let magnitude = base.abs().powf(exponent);
    if magnitude.is_infinite() && base.is_finite() {
        return Err(Error::range_overflow());
    }
    Ok(if base.is_sign_negative() && exponent.abs() % 2.0 == 1.0 {
        -magnitude
    } else {
        magnitude
    })
}

/// # Safety
/// All arguments borrow live integers. A successful return owns its integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_modpow(base: Word, exponent: Word, modulus: Word) -> Word {
    // SAFETY: the three operands stay rooted by the generated caller.
    let (base, exponent, modulus) = unsafe {
        (
            Int::borrow(base),
            Int::borrow(exponent),
            Int::borrow(modulus),
        )
    };
    finish(
        modular_power(&base, &exponent, &modulus).map(Int::into_raw),
        1,
    )
}

/// Handles either sign of modulus and inverts the base for negative exponents.
pub(super) fn modular_power(base: &Int, exponent: &Int, modulus: &Int) -> Result<Int> {
    let (base, exponent, modulus) = (base.big(), exponent.big(), modulus.big());
    if modulus.is_zero() {
        return Err(Error::new(
            Kind::ValueError,
            "pow() 3rd argument cannot be 0",
        ));
    }
    if modulus.bits() == 1 {
        return Ok(Int::from(0));
    }
    let result = if exponent.is_negative() {
        let Some(inverse) = base.modinv(&modulus) else {
            return Err(Error::new(
                Kind::ValueError,
                "base is not invertible for the given modulus",
            ));
        };
        inverse.modpow(&-exponent.as_ref(), &modulus)
    } else if let Some(power) = exponent.to_u32()
        && base.bits().saturating_mul(u64::from(power)) <= 512
    {
        // At most eight 64-bit limbs are needed for the full power. Reduce it
        // once instead of setting up modular multiplication for a short exponent.
        base.as_ref().pow(power).mod_floor(&modulus)
    } else {
        base.modpow(&exponent, &modulus)
    };
    Ok(Int::new(result))
}
