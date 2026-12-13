//! Scalar math functions with Python-specific domain, range or integer semantics.
use super::*;
use crate::Word;
use num_integer::Integer;

unsafe extern "C" {
    safe fn acosh(x: f64) -> f64;
    safe fn atanh(x: f64) -> f64;
    safe fn ldexp(x: f64, exp: i32) -> f64;
    safe fn remainder(x: f64, y: f64) -> f64;
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_acosh(x: f64) -> f64 {
    if x < 1.0 {
        return finish(
            Err(Error::new(
                Kind::ValueError,
                format!("expected argument value not less than 1, got {}", render(x)),
            )),
            0.0,
        );
    }
    acosh(x)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_atanh(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        return finish(
            Err(Error::new(
                Kind::ValueError,
                format!("expected a number between -1 and 1, got {}", render(x)),
            )),
            0.0,
        );
    }
    atanh(x)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_cosh(x: f64) -> f64 {
    finish(check_math_range(x, x.cosh()), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_sinh(x: f64) -> f64 {
    finish(check_math_range(x, x.sinh()), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_exp(x: f64) -> f64 {
    finish(check_math_range(x, x.exp()), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_tan(x: f64) -> f64 {
    finish(finite_trig(x, f64::tan), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_log(x: f64) -> f64 {
    finish(float_logarithm(x, f64::ln), 0.0)
}

/// # Safety
/// The caller roots a canonical integer through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_log(n: Word) -> f64 {
    // SAFETY: the caller holds the integer.
    let n = unsafe { Int::borrow(n) };
    finish(int_logarithm(&n, f64::ln), 0.0)
}

/// # Safety
/// The caller roots a canonical integer through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_log2(n: Word) -> f64 {
    // SAFETY: the caller holds the integer.
    let n = unsafe { Int::borrow(n) };
    finish(int_logarithm(&n, f64::log2), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_fraction(x: f64) -> f64 {
    if x.is_infinite() {
        0.0f64.copysign(x)
    } else {
        x.fract().copysign(x)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_ulp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let x = x.abs();
    if !x.is_finite() {
        x
    } else if x == f64::MAX {
        x - x.next_down()
    } else {
        x.next_up() - x
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_math_fma(x: f64, y: f64, z: f64) -> f64 {
    let value = x.mul_add(y, z);
    if value.is_nan() && !x.is_nan() && !y.is_nan() && !z.is_nan() {
        finish(
            Err(Error::new(Kind::ValueError, "invalid operation in fma")),
            0.0,
        )
    } else if value.is_infinite() && x.is_finite() && y.is_finite() && z.is_finite() {
        finish(Err(Error::new(Kind::OverflowError, "overflow in fma")), 0.0)
    } else {
        value
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_math_pow(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        return if y == 0.0 { 1.0 } else { x };
    }
    if y.is_nan() {
        return if x == 1.0 { 1.0 } else { y };
    }
    let value = x.powf(y);
    if !x.is_finite() || !y.is_finite() {
        return value;
    }
    if value.is_nan() || (x == 0.0 && y < 0.0) {
        finish(Err(Error::new(Kind::ValueError, "math domain error")), 0.0)
    } else {
        finish(check_math_range(x, value), 0.0)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_math_remainder(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if y.is_nan() {
        return y;
    }
    let value = remainder(x, y);
    if value.is_nan() {
        return finish(Err(Error::new(Kind::ValueError, "math domain error")), 0.0);
    }
    value
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_math_isclose(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    if rel < 0.0 || abs < 0.0 {
        return finish(
            Err(Error::new(
                Kind::ValueError,
                "tolerances must be non-negative",
            )),
            false,
        );
    }
    let diff = (a - b).abs();
    a == b
        || (a.is_finite()
            && b.is_finite()
            && (diff <= (rel * a).abs() || diff <= (rel * b).abs() || diff <= abs))
}

/// # Safety
/// The caller roots the canonical integer exponent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_ldexp(x: f64, n: Word) -> f64 {
    // SAFETY: the caller holds the exponent.
    let n = unsafe { Int::borrow(n) };
    let exp = n
        .as_small()
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or_else(|| {
            if n.big().is_negative() {
                i32::MIN
            } else {
                i32::MAX
            }
        });
    finish(check_math_range(x, ldexp(x, exp)), 0.0)
}

/// # Safety
/// The caller roots the canonical integer step count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_next_steps(x: f64, y: f64, n: Word) -> f64 {
    // SAFETY: the caller holds the count.
    let n = unsafe { Int::borrow(n) };
    let steps = match n.as_small() {
        Some(0) => return x,
        Some(n) if n > 0 => n as u64,
        _ if n.big().is_negative() => {
            return finish(
                Err(Error::new(
                    Kind::ValueError,
                    "steps must be a non-negative integer",
                )),
                0.0,
            );
        }
        _ => n.big().to_u64().unwrap_or(u64::MAX),
    };
    if x.is_nan() {
        return x;
    }
    if y.is_nan() {
        return y;
    }
    // Index the finite values and infinities in order, sharing one index
    // between the zeros. An intermediate zero retains the starting sign.
    let rank = |value: f64| {
        let magnitude = value.abs().to_bits() as i64;
        if value.is_sign_negative() {
            -magnitude
        } else {
            magnitude
        }
    };
    let a = rank(x);
    let b = rank(y);
    if steps >= a.abs_diff(b) {
        return y;
    }
    let pos = if a < b {
        a.wrapping_add_unsigned(steps)
    } else {
        a.wrapping_sub_unsigned(steps)
    };
    let magnitude = f64::from_bits(pos.unsigned_abs());
    match pos.cmp(&0) {
        Ordering::Equal => magnitude.copysign(x),
        Ordering::Less => -magnitude,
        Ordering::Greater => magnitude,
    }
}

/// # Safety
/// The caller roots a canonical integer. Success transfers one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_isqrt(n: Word) -> Word {
    // SAFETY: the caller holds the integer.
    let n = unsafe { Int::borrow(n) };
    if let Some(small) = n.as_small()
        && small >= 0
    {
        return Int::from(small.isqrt()).into_raw();
    }
    let n = n.big();
    if n.is_negative() {
        return finish(
            Err(Error::new(
                Kind::ValueError,
                "isqrt() argument must be nonnegative",
            )),
            1,
        );
    }
    Int::new(n.sqrt()).into_raw()
}

/// # Safety
/// The caller roots both canonical integers and takes the returned integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_gcd(a: Word, b: Word) -> Word {
    // SAFETY: both arguments are rooted by the caller.
    let (a, b) = unsafe { (Int::borrow(a), Int::borrow(b)) };
    match (a.as_small(), b.as_small()) {
        (Some(a), Some(b)) => Int::from(a.gcd(&b)),
        _ => Int::new(a.big().gcd(&b.big())),
    }
    .into_raw()
}

/// # Safety
/// The caller roots both canonical integers and takes the returned integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_math_lcm(a: Word, b: Word) -> Word {
    // SAFETY: both arguments are rooted by the caller.
    let (a, b) = unsafe { (Int::borrow(a), Int::borrow(b)) };
    if let (Some(a), Some(b)) = (a.as_small(), b.as_small()) {
        if a == 0 || b == 0 {
            return 1;
        }
        if let Some(result) = (a.abs() / a.gcd(&b)).checked_mul(b.abs()) {
            return Int::from(result).into_raw();
        }
    }
    Int::new(a.big().lcm(&b.big())).into_raw()
}
