//! Signed machine words at the Python conversion boundary.
//!
//! Keep the raw result separate from pending errors. Every bit pattern,
//! including zero and i64::MIN, denotes a valid result in this ABI.
use super::{Bytes, Error, Kind, Result, Str, finish, integer_text};

#[unsafe(no_mangle)]
pub extern "C" fn imre_i64_zero_divisor() {
    Error::new(Kind::ZeroDivisionError, "division by zero").raise();
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_i64_negative_shift() {
    Error::new(Kind::ValueError, "negative shift count").raise();
}

/// Validation (including the input digit limit) happens before reduction.
fn accumulate(negative: bool, digits: &str, radix: u32) -> i64 {
    let mut word = 0i64;
    for digit in digits.bytes().filter(|&b| b != b'_') {
        let n = char::from(digit).to_digit(radix).expect("validated digits");
        word = word
            .wrapping_mul(i64::from(radix))
            .wrapping_add(i64::from(n));
    }
    if negative { word.wrapping_neg() } else { word }
}

fn decimal(input: &str, limit: u32) -> Result<Option<i64>> {
    super::parse_decimal_with(input, limit, Some, |s| {
        let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
        Ok(Some(accumulate(s.starts_with('-'), digits, 10)))
    })
}

/// # Safety
/// The caller roots this immutable string through the parse.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_i64_parse(value: *const Str) -> i64 {
    // SAFETY: the generated caller retains the source until this call returns.
    let input = unsafe { &*value };
    finish(
        decimal(input, integer_text::decimal_digit_limit())
            .and_then(|v| v.ok_or_else(|| integer_text::invalid_literal(input))),
        0,
    )
}

/// # Safety
/// The caller roots this immutable string through the parse.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_i64_parse_hex(value: *const Str) -> i64 {
    // SAFETY: the generated caller retains the source until this call returns.
    let input = unsafe { &*value };
    finish(
        integer_text::parse_radix_with(input, 16, |negative, digits, base| {
            Ok(Some(accumulate(negative, digits, base)))
        })
        .and_then(|v| v.ok_or_else(|| integer_text::invalid_literal_in_base(input, 16))),
        0,
    )
}

/// # Safety
/// The caller roots the bytes owner until parsing is complete.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_i64_parse_bytes(value: *const Bytes) -> i64 {
    // SAFETY: the caller holds a live immutable bytes handle.
    let bytes = unsafe { (*value).as_slice() };
    finish(integer_text::decimal_bytes_with(bytes, decimal), 0)
}

/// Truncate toward zero, then take the signed residue. A direct Rust cast
/// saturates out of range. LLVM fptosi can produce poison for those inputs.
#[unsafe(no_mangle)]
pub extern "C" fn imre_i64_from_float(value: f64) -> i64 {
    if let Err(error) = super::floats::check_integer_input(value) {
        return error.returning(0);
    }
    if value.abs() < 9223372036854775808.0 {
        return value as i64;
    }
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 2047) as u32 - 1023;
    let significand = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
    let magnitude = significand.checked_shl(exponent - 52).unwrap_or(0) as i64;
    if value.is_sign_negative() {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_only_validated_digits() {
        for (s, n) in [
            ("-9223372036854775809", i64::MAX),
            ("+18446744073709551615", -1),
            ("18446744073709551616", 0),
            ("  ١_٢٣٤  ", 1234),
            ("-36_893_488_147_419_103_233", -1),
        ] {
            assert_eq!(decimal(s, 0).ok().unwrap(), Some(n));
        }
        for s in ["", "3__4", "  +_9", "023\0", "- 1", "¼"] {
            assert_eq!(decimal(s, 0).ok().unwrap(), None);
        }
        assert!(decimal("00000000", 7).is_err());
        assert_eq!(
            integer_text::parse_radix_with("0x1_ffff_ffff_ffff_ffff", 16, |neg, d, b| Ok(Some(
                accumulate(neg, d, b)
            )))
            .ok()
            .unwrap(),
            Some(-1)
        );
    }

    #[test]
    fn finite_float_residue_uses_the_significand() {
        for (value, result) in [
            (-1.9, -1),
            (-0.0, 0),
            (2f64.powi(63), i64::MIN),
            (2f64.powi(64) + 4096., 4096),
            (-2f64.powi(64) - 4096., -4096),
            (2f64.powi(115) + 2f64.powi(63), i64::MIN),
            (f64::MAX, 0),
        ] {
            assert_eq!(imre_i64_from_float(value), result);
        }
    }
}
