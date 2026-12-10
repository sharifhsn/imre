//! Binary64 operations that need Python's checks or arbitrary-precision integers.
//! Ordinary float values are unboxed; only present `float | None` values own an
//! `Rc<f64>`. A nullable pointer preserves every bit pattern without reserving a
//! NaN payload or conflating signed zero with absence.
use crate::Word;

mod fromhex;
pub(crate) use fromhex::parse_hex;

use crate::StrOwner;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::rc::Rc;

use num_bigint::BigInt;
use num_traits::{FromPrimitive, Signed, ToPrimitive, Zero};

use super::{Bytes, Error, Int, Kind, Result, Str, finish, output_text};
use crate::integer_text::decimal_digit;
use crate::objects::exceptions::string_repr;

/// Returns a nullable-word owner. Bare float storage never calls this helper.
#[unsafe(no_mangle)]
pub extern "C" fn imre_float_box(value: f64) -> Word {
    Rc::into_raw(Rc::new(value)) as Word
}

/// # Safety
/// `value` is a rooted, present optional-float word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_unbox(value: Word) -> f64 {
    // SAFETY: the caller supplies a live allocation of the exact payload type.
    unsafe { *(value as *const f64) }
}

/// # Safety
/// `value` is a rooted optional-float word, or zero for None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_box_retain(value: Word) {
    if value != 0 {
        // SAFETY: the caller roots a present optional-float allocation.
        unsafe { Rc::increment_strong_count(value as *const f64) };
    }
}

/// # Safety
/// Transfers one optional-float reference, or accepts zero for None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_box_release(value: Word) {
    if value != 0 {
        // SAFETY: the caller transfers the reference being released.
        unsafe { Rc::decrement_strong_count(value as *const f64) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_str(value: f64) -> *const Str {
    StrOwner::into_raw(StrOwner::new(render(value)))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_print_float(value: f64) {
    output_text(&render(value));
}

pub(crate) use imre_ast::numbers::float_repr as render;

/// # Safety
/// `value` is a rooted canonical Int handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_float(value: Word) -> f64 {
    // SAFETY: this helper borrows the caller's rooted Int.
    let value = unsafe { Int::borrow(value) };
    crate::finish(int_to_float(&value), 0.0)
}

/// Round an unsigned integer magnitude to binary64, returning infinity on overflow.
fn magnitude_to_float(magnitude: &num_bigint::BigUint) -> f64 {
    let mut digits = magnitude.iter_u64_digits().rev();
    match digits.len() {
        0 | 1 => digits.next().unwrap_or(0) as f64,
        2..=16 => {
            let high = u128::from(digits.next().unwrap());
            let low = u128::from(digits.next().unwrap());
            let shift = 64 * digits.len() as i32;
            // The top two words contain more than 53 bits. A nonzero tail
            // distinguishes an exact midpoint from a value just above it.
            let sticky = u128::from(digits.any(|digit| digit != 0));
            ((high << 64 | low | sticky) as f64) * 2.0_f64.powi(shift)
        }
        // More than 1024 magnitude bits always exceed the finite binary64 range.
        _ => f64::INFINITY,
    }
}

pub(super) fn int_to_float(value: &Int) -> Result<f64> {
    if let Some(value) = value.as_small() {
        return Ok(value as f64);
    }
    let value = value.big();
    let magnitude = magnitude_to_float(value.magnitude());
    if magnitude.is_infinite() {
        Err(Error::new(
            Kind::OverflowError,
            "int too large to convert to float",
        ))
    } else {
        Ok(if value.is_negative() {
            -magnitude
        } else {
            magnitude
        })
    }
}

/// Compute a logarithm from the stored integer, retaining its exponent on float overflow.
pub(crate) fn int_logarithm(integer: &Int, log: fn(f64) -> f64) -> Result<f64> {
    let domain_error = || Error::new(Kind::ValueError, "expected a positive input");
    if let Some(small) = integer.as_small() {
        return if small > 0 {
            Ok(log(small as f64))
        } else {
            Err(domain_error())
        };
    }
    let n = integer.big();
    if n.sign() != num_bigint::Sign::Plus {
        return Err(domain_error());
    }
    let magnitude = n.magnitude();
    let x = magnitude_to_float(magnitude);
    if x.is_finite() {
        return Ok(log(x));
    }
    // CPython's loghelper uses a rounded mantissa and a separate exponent
    // on overflow. Keep one sticky bit so the cast rounds ties correctly.
    let mut exponent = magnitude.bits();
    let shift = exponent - u64::from(u64::BITS);
    let mut digits = magnitude.iter_u64_digits().rev();
    let prefix = (u128::from(digits.next().unwrap()) << 64) | u128::from(digits.next().unwrap());
    let high = ((prefix << prefix.leading_zeros()) >> 64) as u64;
    // Lower digits can affect rounding only at a midpoint in the high word.
    let halfway = 1_u64 << (u64::BITS - f64::MANTISSA_DIGITS - 1);
    let sticky = high & (2 * halfway - 1) == halfway && magnitude.trailing_zeros().unwrap() < shift;
    let mut mantissa = (high | u64::from(sticky)) as f64 * 2.0_f64.powi(-64);
    if mantissa == 1.0 {
        mantissa = 0.5;
        exponent += 1;
    }
    Ok(log(mantissa) + log(2.0) * exponent as f64)
}

pub(crate) fn float_logarithm(x: f64, log: fn(f64) -> f64) -> Result<f64> {
    // CPython returns the input NaN, including its signaling bit and payload.
    if x.is_nan() {
        return Ok(x);
    }
    if x <= 0.0 {
        return Err(Error::new(
            Kind::ValueError,
            format!("expected a positive input, got {}", render(x)),
        ));
    }
    Ok(log(x))
}

/// C-style remainder retains the dividend's sign, including exact zero.
pub(crate) fn fmod(dividend: f64, divisor: f64) -> Result<f64> {
    let remainder = dividend % divisor;
    if remainder.is_nan() && !dividend.is_nan() && !divisor.is_nan() {
        return Err(Error::new(Kind::ValueError, "math domain error"));
    }
    Ok(remainder)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_fmod(dividend: f64, divisor: f64) -> f64 {
    finish(fmod(dividend, divisor), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_degrees(value: f64) -> f64 {
    value.to_degrees()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_radians(value: f64) -> f64 {
    value.to_radians()
}

/// Convert a unary math overflow to Python's error while retaining infinities at infinity.
pub(crate) fn check_math_range(input: f64, result: f64) -> Result<f64> {
    if input.is_finite() && result.is_infinite() {
        return Err(Error::new(Kind::OverflowError, "math range error"));
    }
    Ok(result)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_exp2(x: f64) -> f64 {
    finish(check_math_range(x, x.exp2()), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_expm1(x: f64) -> f64 {
    finish(check_math_range(x, x.exp_m1()), 0.0)
}

unsafe extern "C" {
    safe fn tgamma(x: f64) -> f64;
    #[cfg(unix)]
    fn lgamma_r(x: f64, sign: *mut std::ffi::c_int) -> f64;
    #[cfg(not(unix))]
    safe fn lgamma(x: f64) -> f64;
}

/// Gamma and log-absolute-gamma share their finite poles but differ at negative infinity.
pub(crate) fn gamma(x: f64, logarithmic: bool) -> Result<f64> {
    if x.is_nan() {
        return Ok(x);
    }
    if x <= 0.0 && x == x.trunc() && (x.is_finite() || !logarithmic) {
        return Err(Error::new(
            Kind::ValueError,
            format!(
                "expected a noninteger or positive integer, got {}",
                render(x)
            ),
        ));
    }
    let result = if logarithmic {
        #[cfg(unix)]
        {
            let mut sign = 0;
            // SAFETY: libm writes the sign through a valid pointer to a local int.
            unsafe { lgamma_r(x, &mut sign) }
        }
        #[cfg(not(unix))]
        {
            lgamma(x)
        }
    } else if (1.0..=23.0).contains(&x) && x == x.trunc() {
        // CPython returns the exact binary64 factorials 0! through 22!.
        (1..x as u8).map(f64::from).product()
    } else {
        tgamma(x)
    };
    check_math_range(x, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_gamma(x: f64) -> f64 {
    finish(gamma(x, false), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_lgamma(x: f64) -> f64 {
    finish(gamma(x, true), 0.0)
}

pub(crate) fn log1p(value: f64) -> Result<f64> {
    if value <= -1.0 {
        return Err(Error::new(
            Kind::ValueError,
            format!("expected argument value > -1, got {}", render(value)),
        ));
    }
    // Some platform log1p implementations lose the sign of zero.
    Ok(if value == 0.0 { value } else { value.ln_1p() })
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_log1p(value: f64) -> f64 {
    finish(log1p(value), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_log2(value: f64) -> f64 {
    finish(float_logarithm(value, f64::log2), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_log10(value: f64) -> f64 {
    finish(float_logarithm(value, f64::log10), 0.0)
}

/// # Safety
/// `value` is a rooted canonical Int handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_log10(value: Word) -> f64 {
    // SAFETY: the caller keeps the integer rooted during the call.
    let value = unsafe { Int::borrow(value) };
    finish(int_logarithm(&value, f64::log10), 0.0)
}

/// Validate the common domain of asin and acos, allowing NaN through to libm.
fn asin_acos_argument(value: f64) -> Result<f64> {
    if value.abs() > 1.0 {
        return Err(Error::new(
            Kind::ValueError,
            format!(
                "expected a number in range from -1 up to 1, got {}",
                render(value)
            ),
        ));
    }
    Ok(value)
}

pub(crate) fn acos(value: f64) -> Result<f64> {
    asin_acos_argument(value).map(f64::acos)
}

pub(crate) fn asin(value: f64) -> Result<f64> {
    asin_acos_argument(value).map(f64::asin)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_acos(value: f64) -> f64 {
    finish(acos(value), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_asin(value: f64) -> f64 {
    finish(asin(value), 0.0)
}

/// Compute Python math.sqrt after the caller has converted its numeric operand.
pub(crate) fn sqrt(value: f64) -> Result<f64> {
    if value < 0.0 {
        return Err(Error::new(
            Kind::ValueError,
            format!("expected a nonnegative input, got {}", render(value)),
        ));
    }
    Ok(value.sqrt())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_sqrt(value: f64) -> f64 {
    finish(sqrt(value), 0.0)
}

/// Apply a trigonometric operation with Python's infinity-domain check.
fn finite_trig(value: f64, operation: fn(f64) -> f64) -> Result<f64> {
    if value.is_infinite() {
        return Err(Error::new(
            Kind::ValueError,
            format!("expected a finite input, got {}", render(value)),
        ));
    }
    check_math_range(value, operation(value))
}

pub(crate) fn sin(value: f64) -> Result<f64> {
    finite_trig(value, f64::sin)
}

pub(crate) fn cos(value: f64) -> Result<f64> {
    finite_trig(value, f64::cos)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_sin(value: f64) -> f64 {
    finish(sin(value), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_cos(value: f64) -> f64 {
    finish(cos(value), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_float_int(value: f64) -> Word {
    finish(float_to_integer(value).map(|n| Int::new(n).into_raw()), 1)
}

/// `round(x)`: the nearest integer, with a tie going to the even one.
#[unsafe(no_mangle)]
pub extern "C" fn imre_float_round(value: f64) -> Word {
    finish(
        float_to_integer(value.round_ties_even()).map(|n| Int::new(n).into_raw()),
        1,
    )
}

/// `round(x, ndigits)`: the float nearest to `x` rounded to `ndigits` decimal
/// places. CPython rounds the exact binary value to a decimal string, a tie
/// going to the even digit, and parses that string; so does this.
///
/// # Safety
/// `ndigits` is a live integer word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_round_digits(value: f64, ndigits: Word) -> f64 {
    // SAFETY: the caller roots the integer through this borrow.
    let ndigits = unsafe { Int::borrow(ndigits) };
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    // CPython's limits: past them every digit is kept, or none is.
    let places = match ndigits.as_small() {
        Some(places) if (-308..=323).contains(&places) => places,
        Some(places) if places > 0 => return value,
        Some(_) => return 0.0 * value,
        None if ndigits.big().is_negative() => return 0.0 * value,
        None => return value,
    };
    let bits = value.abs().to_bits();
    let (mantissa, exponent) = match (bits >> 52) as i64 {
        0 => (bits, -1074),
        biased => ((bits & ((1 << 52) - 1)) | (1 << 52), biased - 1075),
    };
    let ten = |power: i64| num_bigint::BigUint::from(10_u32).pow(power as u32);
    let mut numerator = num_bigint::BigUint::from(mantissa);
    let mut denominator = num_bigint::BigUint::from(1_u32);
    if exponent >= 0 {
        numerator <<= exponent as usize;
    } else {
        denominator <<= (-exponent) as usize;
    }
    if places >= 0 {
        numerator *= ten(places);
    } else {
        denominator *= ten(-places);
    }
    let mut quotient = &numerator / &denominator;
    let twice = (numerator - &quotient * &denominator) << 1_usize;
    let odd = quotient.to_bytes_le()[0] & 1 == 1;
    if twice > denominator || (twice == denominator && odd) {
        quotient += 1_u32;
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let rounded: f64 = format!("{sign}{quotient}e{}", -places)
        .parse()
        .expect("a decimal integer with an exponent");
    if rounded.is_infinite() {
        return Error::new(
            Kind::OverflowError,
            "rounded value too large to represent",
        )
        .returning(0.0);
    }
    rounded
}

/// `round(n, ndigits)` of an integer: `n` itself for a count of zero or more,
/// otherwise the nearest multiple of that power of ten, a tie going to the even one.
///
/// # Safety
/// Both arguments are live integer words. The caller owns the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_round(value: Word, ndigits: Word) -> Word {
    // SAFETY: the caller roots both integers through these borrows.
    let (value, ndigits) = unsafe { (Int::borrow(value), Int::borrow(ndigits)) };
    let negative = ndigits
        .as_small()
        .map_or_else(|| ndigits.big().is_negative(), |places| places < 0);
    if !negative {
        return (*value).clone().into_raw();
    }
    let number = value.big();
    // Each decimal digit takes more than three bits: a larger power rounds to zero.
    let power = match ndigits.as_small() {
        Some(places) if places.unsigned_abs() <= number.bits() / 3 + 2 => places.unsigned_abs(),
        _ => return Int::from(0).into_raw(),
    };
    let unit = BigInt::from(10).pow(power as u32);
    let (mut quotient, remainder) = num_integer::Integer::div_mod_floor(&*number, &unit);
    let twice: BigInt = remainder << 1_usize;
    let odd = num_integer::Integer::is_odd(&quotient);
    if twice > unit || (twice == unit && odd) {
        quotient += 1;
    }
    Int::new(quotient * unit).into_raw()
}

/// Truncate a finite float and preserve Python's distinct NaN and infinity errors.
pub(super) fn float_to_integer(value: f64) -> Result<BigInt> {
    if value.is_nan() {
        return Err(Error::new(
            Kind::ValueError,
            "cannot convert float NaN to integer",
        ));
    }
    if value.is_infinite() {
        return Err(Error::new(
            Kind::OverflowError,
            "cannot convert float infinity to integer",
        ));
    }
    Ok(BigInt::from_f64(value).unwrap())
}

/// Validates Python's decimal grammar before Rust performs correctly rounded
/// conversion. Rust alone also accepts forms outside Python's grammar. Underscores
/// may separate digits only, including in the exponent; Unicode decimal digits
/// and surrounding Unicode whitespace are normalized before validation.
pub(crate) fn parse(source: &str) -> Option<f64> {
    let source = source.trim();
    let mut normalized = if source.is_ascii() {
        Cow::Borrowed(source)
    } else {
        let mut normalized = String::with_capacity(source.len());
        for character in source.chars() {
            if character.is_ascii() {
                normalized.push(character);
            } else {
                let digit = decimal_digit(character)?;
                normalized.push(char::from(b'0' + digit));
            }
        }
        Cow::Owned(normalized)
    };
    let bytes = normalized.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'_'
            && (index == 0
                || !bytes[index - 1].is_ascii_digit()
                || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
    }
    if normalized.contains('_') {
        normalized = Cow::Owned(normalized.replace('_', ""));
    }
    let unsigned = normalized.strip_prefix(['+', '-']).unwrap_or(&normalized);
    let negative = normalized.starts_with('-');
    if unsigned.eq_ignore_ascii_case("nan") {
        return Some(f64::NAN.copysign(if negative { -1.0 } else { 1.0 }));
    }
    if unsigned.eq_ignore_ascii_case("inf") || unsigned.eq_ignore_ascii_case("infinity") {
        return Some(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    let bytes = unsigned.as_bytes();
    let mut index = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    let mut digits = index;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        digits += index - start;
    }
    if digits == 0 {
        return None;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return None;
        }
    }
    (index == bytes.len())
        .then(|| normalized.parse().ok())
        .flatten()
}

pub(crate) const INVALID_STRING_PREFIX: &str = "could not convert string to float: ";

/// Parse an exact Python string, preserving its original spelling on failure.
pub(crate) fn parse_str(value: &str) -> Result<f64> {
    parse(value).ok_or_else(|| {
        Error::new(
            Kind::ValueError,
            format!("{INVALID_STRING_PREFIX}{}", string_repr(value)),
        )
    })
}

/// # Safety
/// `value` is a rooted string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_parse(value: *const Str) -> f64 {
    // SAFETY: the caller keeps this immutable string alive.
    let value = unsafe { &*value };
    finish(parse_str(value), 0.0)
}

/// Apply the float grammar to ASCII buffer contents.
pub(crate) fn parse_bytes(bytes: &[u8]) -> Option<f64> {
    bytes
        .is_ascii()
        .then(|| std::str::from_utf8(bytes).expect("ASCII is valid UTF-8"))
        .and_then(parse)
}

/// Parses the ASCII byte grammar without applying Unicode text normalization.
///
/// # Safety
/// `value` is a rooted immutable bytes handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_float(value: *const Bytes) -> f64 {
    // SAFETY: the caller keeps this immutable bytes allocation alive.
    let bytes = unsafe { &*value };
    let parsed = parse_bytes(bytes);
    finish(
        parsed.ok_or_else(|| Error::new(Kind::ValueError, "could not convert bytes to float")),
        0.0,
    )
}

/// True division, floor division, and modulo use opcodes 0, 1, and 2.
/// Python's floor quotient follows its corrected remainder, rather than simply
/// flooring a rounded `left / right` (for example, `1.0 // 0.1 == 9.0`).
#[unsafe(no_mangle)]
pub extern "C" fn imre_float_divide(left: f64, right: f64, operation: u32) -> f64 {
    if right == 0.0 {
        return Error::new(Kind::ZeroDivisionError, "division by zero").returning(0.0);
    }
    if operation == 0 {
        return left / right;
    }
    let remainder = left % right;
    if operation == 2 {
        signed_remainder(remainder, right)
    } else {
        floor_quotient(left, right, remainder)
    }
}

/// Write the quotient and remainder of a typed float divmod.
///
/// # Safety
/// `fields` must point to two writable, aligned doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_divmod(left: f64, right: f64, fields: *mut [f64; 2]) -> i32 {
    if right == 0.0 {
        return Error::new(Kind::ZeroDivisionError, "division by zero").returning(0);
    }
    let (quotient, remainder) = divmod_nonzero(left, right);
    // SAFETY: the caller supplies the storage for both results.
    unsafe { fields.write([quotient, remainder]) };
    1
}

/// Compute both results from one remainder operation, as in CPython's float_divmod.
pub(super) fn divmod_nonzero(left: f64, right: f64) -> (f64, f64) {
    debug_assert!(right != 0.0);
    let remainder = left % right;
    (
        floor_quotient(left, right, remainder),
        signed_remainder(remainder, right),
    )
}

fn signed_remainder(remainder: f64, divisor: f64) -> f64 {
    if remainder == 0.0 {
        0.0_f64.copysign(divisor)
    } else if (remainder < 0.0) != (divisor < 0.0) {
        remainder + divisor
    } else {
        remainder
    }
}

fn floor_quotient(left: f64, right: f64, remainder: f64) -> f64 {
    let mut quotient = (left - remainder) / right;
    if remainder != 0.0 && (remainder < 0.0) != (right < 0.0) {
        quotient -= 1.0;
    }
    if quotient == 0.0 {
        0.0_f64.copysign(left / right)
    } else {
        let floor = quotient.floor();
        if quotient - floor > 0.5 {
            floor + 1.0
        } else {
            floor
        }
    }
}

/// Compares exactly by truncating the finite float to an integer, then resolving
/// an equal truncation using its fractional sign. No integer is rounded to f64.
/// The fourth result, 2, denotes unordered comparison with NaN.
pub(crate) fn compare(integer: &Int, float: f64) -> i32 {
    if float.is_nan() {
        return 2;
    }
    if float.is_infinite() {
        return if float.is_sign_positive() { -1 } else { 1 };
    }
    let truncated = BigInt::from_f64(float).unwrap();
    match integer.big().as_ref().cmp(&truncated) {
        Ordering::Less => -1,
        Ordering::Greater => 1,
        Ordering::Equal => {
            let fraction = float.fract();
            if fraction > 0.0 {
                -1
            } else {
                i32::from(fraction < 0.0)
            }
        }
    }
}

/// # Safety
/// `integer` is a rooted canonical Int handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_float_compare(integer: Word, float: f64) -> i32 {
    // SAFETY: the caller roots the canonical Int for this nonreentrant operation.
    let integer = unsafe { Int::borrow(integer) };
    compare(&integer, float)
}

/// Rounds a positive rational directly to binary64, with one exact division and
/// ties to even. Scaling the integers, rather than converting both operands,
/// permits finite results such as `10**400 / 10**400` and avoids double rounding
/// at the subnormal boundary. Only the final sign bit is applied afterward.
pub(super) fn ratio(left: &Int, right: &Int) -> Result<f64> {
    // Both integer conversions are exact in this range, so hardware division
    // has the same single rounding as the arbitrary-precision path below.
    if let (Some(left), Some(right)) = (left.as_small(), right.as_small())
        && left.unsigned_abs() <= 1_u64 << 53
        && right.unsigned_abs() <= 1_u64 << 53
    {
        return if right == 0 {
            Err(Error::new(Kind::ZeroDivisionError, "division by zero"))
        } else {
            Ok(left as f64 / right as f64)
        };
    }
    let left = left.big();
    let right = right.big();
    if right.is_zero() {
        return Err(Error::new(Kind::ZeroDivisionError, "division by zero"));
    }
    let sign = u64::from(left.is_negative() != right.is_negative()) << 63;
    let left = left.magnitude();
    let right = right.magnitude();
    if left.is_zero() {
        return Ok(f64::from_bits(sign));
    }
    let difference = i128::from(left.bits()) - i128::from(right.bits());
    if difference > 1024 {
        return Err(Error::new(
            Kind::OverflowError,
            "integer division result too large for a float",
        ));
    }
    if difference < -1075 {
        return Ok(f64::from_bits(sign));
    }
    let mut exponent = difference as i32;
    let below_power = if exponent >= 0 {
        left < &(right << exponent as usize)
    } else {
        &(left << (-exponent) as usize) < right
    };
    exponent -= i32::from(below_power);
    if exponent > 1023 {
        return Err(Error::new(
            Kind::OverflowError,
            "integer division result too large for a float",
        ));
    }
    let subnormal = exponent < -1022;
    let shift = if subnormal { 1074 } else { 52 - exponent };
    let (numerator, denominator) = if shift >= 0 {
        (left << shift as usize, right.clone())
    } else {
        (left.clone(), right << (-shift) as usize)
    };
    let quotient = &numerator / &denominator;
    let remainder = numerator - &quotient * &denominator;
    let mut significand = quotient.to_u64().unwrap();
    match (remainder << 1_usize).cmp(&denominator) {
        Ordering::Greater => significand += 1,
        Ordering::Equal => significand += significand & 1,
        Ordering::Less => {}
    }
    let bits = if subnormal {
        significand
    } else {
        if significand == 1_u64 << 53 {
            significand >>= 1;
            exponent += 1;
        }
        if exponent > 1023 {
            return Err(Error::new(
                Kind::OverflowError,
                "integer division result too large for a float",
            ));
        }
        (((exponent + 1023) as u64) << 52) | (significand - (1_u64 << 52))
    };
    Ok(f64::from_bits(sign | bits))
}

/// # Safety
/// Both arguments are rooted canonical Int handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_true_divide(left: Word, right: Word) -> f64 {
    // SAFETY: both handles remain rooted throughout this operation.
    let (left, right) = unsafe { (Int::borrow(left), Int::borrow(right)) };
    finish(ratio(&left, &right), 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quotient(left: BigInt, right: BigInt) -> f64 {
        ratio(&Int::new(left), &Int::new(right))
            .unwrap_or_else(|_| panic!("unexpected ratio error"))
    }

    #[test]
    fn square_root_checks_domain_and_preserves_special_values() {
        assert_eq!(sqrt(9.0).ok().unwrap(), 3.0);
        assert_eq!(sqrt(-0.0).ok().unwrap().to_bits(), (-0.0_f64).to_bits());
        assert_eq!(sqrt(f64::INFINITY).ok().unwrap(), f64::INFINITY);
        assert!(sqrt(f64::NAN).ok().unwrap().is_nan());
        assert!(sqrt(-1.0).is_err());
        assert!(sqrt(f64::NEG_INFINITY).is_err());
    }

    #[test]
    fn trigonometric_domain_checks_preserve_nan_and_signed_zero() {
        assert_eq!(sin(-0.0).ok().unwrap().to_bits(), (-0.0_f64).to_bits());
        assert_eq!(cos(-0.0).ok().unwrap(), 1.0);
        assert!(sin(f64::NAN).ok().unwrap().is_nan());
        assert!(cos(f64::NAN).ok().unwrap().is_nan());
        for value in [f64::NEG_INFINITY, f64::INFINITY] {
            assert!(sin(value).is_err());
            assert!(cos(value).is_err());
        }
    }

    #[test]
    fn ratios_round_once_at_normal_subnormal_and_overflow_boundaries() {
        let huge = BigInt::from(10).pow(400);
        assert_eq!(quotient(huge.clone(), huge), 1.0);
        assert_eq!(quotient(1.into(), 10.into()), 0.1);
        assert_eq!(quotient(1.into(), BigInt::from(1) << 1075), 0.0);
        assert_eq!(
            quotient((-1).into(), BigInt::from(1) << 1075).to_bits(),
            (-0.0_f64).to_bits()
        );
        assert_eq!(quotient(3.into(), BigInt::from(1) << 1075).to_bits(), 2);
        let max: BigInt = (BigInt::from(1) << 1024_usize) - (BigInt::from(1) << 971_usize);
        assert_eq!(quotient(max.clone(), 1.into()), f64::MAX);
        assert!(
            ratio(
                &Int::new(max + (BigInt::from(1) << 970)),
                &Int::new(1.into())
            )
            .is_err()
        );
        assert_eq!(
            quotient(
                BigInt::from(1) << 53_usize,
                (BigInt::from(1) << 53_usize) + 1
            ),
            0.9999999999999999
        );
    }

    #[test]
    fn mixed_comparisons_keep_integer_precision() {
        let rounded = Int::new(BigInt::from(9_007_199_254_740_993_u64));
        assert_eq!(compare(&rounded, 9_007_199_254_740_992.0), 1);
        let enormous = Int::new(BigInt::from(1) << 4096);
        assert_eq!(compare(&enormous, f64::MAX), 1);
        assert_eq!(compare(&enormous, f64::INFINITY), -1);
        assert_eq!(compare(&enormous, f64::NAN), 2);
        assert_eq!(compare(&Int::new(0.into()), -0.5), 1);
        assert_eq!(compare(&Int::new(0.into()), 0.5), -1);
        assert_eq!(compare(&Int::new(0.into()), -0.0), 0);
    }

    #[test]
    fn decimal_parser_checks_separators_unicode_and_special_values() {
        assert_eq!(parse(" \u{2003}-١_٢.٥e+٢\u{a0}"), Some(-1250.0));
        assert_eq!(parse("1_0.5_0e-0_1"), Some(1.05));
        assert_eq!(parse("-1e-9999").unwrap().to_bits(), (-0.0_f64).to_bits());
        assert_eq!(parse("+INFINITY"), Some(f64::INFINITY));
        assert!(parse("-NaN").unwrap().is_nan());
        for invalid in [
            "", "_1", "1_", "1__2", "1_.0", "1._0", "1e_2", "1e+_2", ".", "1e", "0x1", "nan(1)",
            "1\0", "1 2", "²", "\u{1c}1",
        ] {
            assert!(parse(invalid).is_none(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn floor_and_modulo_preserve_python_corrections_and_zero_signs() {
        assert_eq!(imre_float_divide(1.0, 0.1, 1), 9.0);
        assert_eq!(imre_float_divide(-1.0, 0.1, 1), -10.0);
        assert_eq!(imre_float_divide(1.0, -2.0, 2), -1.0);
        assert_eq!(
            imre_float_divide(0.0, -2.0, 1).to_bits(),
            (-0.0_f64).to_bits()
        );
        assert_eq!(
            imre_float_divide(2.0, -1.0, 2).to_bits(),
            (-0.0_f64).to_bits()
        );
        assert!(imre_float_divide(f64::INFINITY, 1.0, 1).is_nan());
    }

    #[test]
    fn shortest_formatting_uses_python_decimal_ties_and_exponents() {
        for (value, expected) in [
            (f64::from_bits(0x4309_9999_9999_999a), "900719925474099.2"),
            (-0.0, "-0.0"),
            (1e-5, "1e-05"),
            (-1.25e-5, "-1.25e-05"),
            (1e-4, "0.0001"),
            (1e16, "1e+16"),
            (5e-324, "5e-324"),
            (f64::NAN, "nan"),
        ] {
            assert_eq!(render(value), expected);
        }
    }

    #[test]
    fn optional_storage_preserves_all_bits_and_owns_independent_references() {
        for bits in [
            0,
            1_u64 << 63,
            f64::INFINITY.to_bits(),
            0x7ff8_0000_0000_0042,
        ] {
            let value = Rc::new(f64::from_bits(bits));
            let weak = Rc::downgrade(&value);
            let word = Rc::into_raw(value) as Word;
            // SAFETY: these exact rooted handles transfer one reference per release.
            unsafe {
                imre_float_box_retain(word);
                assert_eq!(imre_float_unbox(word).to_bits(), bits);
                imre_float_box_release(word);
                assert_eq!(weak.strong_count(), 1);
                imre_float_box_release(word);
                assert_eq!(weak.strong_count(), 0);
                imre_float_box_retain(0);
                imre_float_box_release(0);
            }
        }
    }
}
