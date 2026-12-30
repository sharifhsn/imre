//! Checked scalar operations for an unboxed pair of binary64 components.

use super::{Error, Kind, Result, finish};

fn magnitude(x: f64, y: f64) -> Result<f64> {
    if x.is_infinite() || y.is_infinite() {
        return Ok(f64::INFINITY);
    }
    let value = x.hypot(y);
    if value.is_infinite() {
        return Err(Error::new(Kind::OverflowError, "absolute value too large"));
    }
    Ok(value)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_complex_abs(x: f64, y: f64) -> f64 {
    finish(magnitude(x, y), 0.0)
}

/// Integer power two squares the input and then multiplies by 1+0j.
/// The final product affects signed zeros. If either component square
/// overflows, subtracting finite squares gives infinity or the cross
/// term overflows too. For a NaN partner, recovery of an overflowing
/// complex product likewise yields an infinite component.
fn square(x: f64, y: f64) -> Result<(f64, f64)> {
    let xx = x * x;
    let yy = y * y;
    let xy = x * y;
    let real = xx - yy;
    let imag = xy + xy;
    if xx.is_infinite() || yy.is_infinite() || imag.is_infinite() {
        return Err(Error::new(Kind::OverflowError, "complex exponentiation"));
    }
    Ok((real - 0.0 * imag, imag + 0.0 * real))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_complex_square_real(x: f64, y: f64) -> f64 {
    finish(square(x, y).map(|v| v.0), 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_complex_square_imag(x: f64, y: f64) -> f64 {
    finish(square(x, y).map(|v| v.1), 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complex_magnitude_distinguishes_finite_overflow_from_infinite_inputs() {
        assert_eq!(magnitude(-3.0, 4.0).ok(), Some(5.0));
        assert!(magnitude(f64::MAX, f64::MAX).is_err());
        assert_eq!(
            magnitude(f64::NAN, f64::NEG_INFINITY).ok(),
            Some(f64::INFINITY)
        );
        assert!(magnitude(f64::NAN, 0.0).is_ok_and(f64::is_nan));
    }

    #[test]
    fn complex_power_checks_both_products_and_preserves_the_last_multiply() {
        assert_eq!(square(-3.0, 4.0).ok(), Some((-7.0, -24.0)));
        assert!(square(1e154, 1e154).is_err());
        assert!(square(1e308, f64::NAN).is_err());
        assert!(square(f64::INFINITY, f64::NEG_INFINITY).is_err());
        assert!(square(f64::NAN, 2.0).is_ok_and(|(x, y)| x.is_nan() && y.is_nan()));
        for (x, y, sign) in [(0.0, -0.0, false), (-0.0, 0.0, false), (0.0, -1.0, true)] {
            assert_eq!(
                square(x, y).ok().map(|v| v.1.is_sign_negative()),
                Some(sign)
            );
        }
    }
}
