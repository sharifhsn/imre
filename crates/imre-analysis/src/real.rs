//! Bounds on the actual binary64 results of supported operations.
//! The top element includes both infinities and NaN. No fact here can
//! justify reassociation, erasing a sign of zero, or dropping a rounding
//! step. These bounds only justify conversion to mathematical integers.
use crate::{Fact, Interval, Kind};
use imre_ir::{Binary, Unary};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Real {
    lo: f64,
    hi: f64,
}
// The constructor rejects NaNs. Equal signed zeros have the same set
// of possible integral truncations, and division across zero yields top.
impl Eq for Real {}

impl Default for Real {
    fn default() -> Self {
        Self::UNKNOWN
    }
}

impl Real {
    pub const UNKNOWN: Self = Self {
        lo: f64::NEG_INFINITY,
        hi: f64::INFINITY,
    };
    /// The 53 random bits are divided by 2^53. The right endpoint is
    /// the representable binary64 predecessor of 1.
    pub const UNIT: Self = Self {
        lo: 0.0,
        hi: 1.0_f64.next_down(),
    };

    fn bounds(lo: f64, hi: f64) -> Self {
        if lo.is_finite() && hi.is_finite() && lo <= hi {
            Self { lo, hi }
        } else {
            Self::UNKNOWN
        }
    }

    pub fn point(x: f64) -> Self {
        Self::bounds(x, x)
    }

    pub fn from_int(i: Interval) -> Self {
        match (i.min, i.max) {
            // The implicit int -> double conversion rounds before the
            // operation. In particular i64::MAX rounds UP to 2^63.
            (Some(a), Some(b)) => Self::bounds(a as f64, b as f64),
            _ => Self::UNKNOWN,
        }
    }

    pub fn union(self, rhs: Self) -> Self {
        Self {
            lo: self.lo.min(rhs.lo),
            hi: self.hi.max(rhs.hi),
        }
    }

    pub fn unary(self, op: Unary) -> Self {
        match op {
            Unary::Pos => self,
            Unary::Neg => Self::bounds(-self.hi, -self.lo),
            _ => Self::UNKNOWN,
        }
    }

    pub fn abs(self) -> Self {
        let hi = self.lo.abs().max(self.hi.abs());
        let lo = if self.lo <= 0. && self.hi >= 0. {
            0.
        } else {
            self.lo.abs().min(self.hi.abs())
        };
        Self::bounds(lo, hi)
    }

    /// Round each operation once, like the backend with contraction
    /// disabled. The extrema lie at corners on these finite rectangles.
    pub fn binary(self, op: Binary, b: Self) -> Self {
        if self == Self::UNKNOWN || b == Self::UNKNOWN {
            return Self::UNKNOWN;
        }
        use Binary::*;
        let (a, c) = (self.lo, self.hi);
        let (x, y) = (b.lo, b.hi);
        let values = match op {
            Add => return Self::bounds(a + x, c + y),
            Sub => return Self::bounds(a - y, c - x),
            Mul => [a * x, a * y, c * x, c * y],
            TrueDiv if x > 0. || y < 0. => [a / x, a / y, c / x, c / y],
            _ => return Self::UNKNOWN,
        };
        Self::bounds(
            values.into_iter().fold(f64::INFINITY, f64::min),
            values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    }

    /// Domain of a defined signed truncation. The next binary64 below
    /// -2^63 is already out of range, and +2^63 is never representable.
    pub fn truncated(self) -> Option<Interval> {
        let limit = -(i64::MIN as f64);
        if self.lo >= -limit && self.hi < limit {
            Some(Interval::new(self.lo as i64, self.hi as i64))
        } else {
            None
        }
    }
}

impl Fact {
    pub fn real(reals: Real) -> Self {
        Self {
            reals,
            ..Self::of(Kind::Float)
        }
    }
    pub(crate) fn as_real(&self, kind: Kind) -> Real {
        match kind {
            Kind::Float => self.reals,
            k if k.integer() => Real::from_int(self.interval),
            _ => Real::UNKNOWN,
        }
    }
}
