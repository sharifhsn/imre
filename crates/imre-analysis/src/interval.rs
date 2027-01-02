use imre_ir::{Binary, Compare, Policy, Unary};

/// Missing endpoints are negative and positive infinity respectively.
/// Reachability is independent of the interval (a bottom fact has no kinds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interval {
    pub min: Option<i64>,
    pub max: Option<i64>,
}

impl Interval {
    pub const ALL: Self = Self {
        min: None,
        max: None,
    };
    pub const WORD: Self = Self::new(i64::MIN, i64::MAX);
    pub const LENGTH: Self = Self::new(0, i64::MAX);

    pub const fn full(wrap: bool) -> Self {
        if wrap { Self::WORD } else { Self::ALL }
    }
    pub const fn new(min: i64, max: i64) -> Self {
        assert!(min <= max);
        Self {
            min: Some(min),
            max: Some(max),
        }
    }
    pub const fn point(x: i64) -> Self {
        Self::new(x, x)
    }
    pub fn single(self) -> Option<i64> {
        if self.min == self.max { self.min } else { None }
    }
    pub fn word(self) -> bool {
        self.min.is_some() && self.max.is_some()
    }
    pub fn excludes(self, x: i64) -> bool {
        self.min.is_some_and(|m| m > x) || self.max.is_some_and(|m| m < x)
    }

    /// At a recursive storage join, keep room for a unit step before
    /// opening the endpoint. A length may reach MAX, but its last legal
    /// index is at most MAX-1. Propagate that property through arbitrary
    /// alias, component, parameter and return joins, even when the length
    /// itself grew many times. Each extra threshold can be crossed once.
    /// A real overflow (an absent endpoint) still reaches infinity.
    pub(crate) fn widen_storage(self, joined: Self, wrap: bool) -> Self {
        let mut cut = self.union(joined, true, wrap);
        if !wrap {
            if cut.min.is_none() && joined.min.is_some_and(|x| x > i64::MIN) {
                cut.min = Some(i64::MIN + 1);
            }
            if cut.max.is_none() && joined.max.is_some_and(|x| x < i64::MAX) {
                cut.max = Some(i64::MAX - 1);
            }
        }
        cut
    }

    pub fn union(self, rhs: Self, widen: bool, wrap: bool) -> Self {
        let mut min = self.min.zip(rhs.min).map(|(a, b)| a.min(b));
        let mut max = self.max.zip(rhs.max).map(|(a, b)| a.max(b));
        if widen {
            // Jump to the nearest sign boundary before an open end.
            // This preserves zero as a loop exit without depending on
            // the initial distance to it. Each end can cross each cut
            // at most once. An actual overflow still opens that end.
            if min != self.min {
                min = match min {
                    Some(1..) => Some(1),
                    Some(x @ (0 | i64::MIN)) => Some(x),
                    _ => Self::full(wrap).min,
                };
            }
            if max != self.max {
                max = match max {
                    Some(..=-1) => Some(-1),
                    Some(x @ (0 | i64::MAX)) => Some(x),
                    _ => Self::full(wrap).max,
                };
            }
        }
        Self { min, max }
    }

    pub fn unary(self, op: Unary, policy: Policy) -> Self {
        let wrap = policy.wrap();
        match op {
            Unary::Pos => self,
            Unary::Not => Self::new(0, 1),
            Unary::Invert => Self {
                min: self.max.map(|x| !x),
                max: self.min.map(|x| !x),
            },
            Unary::Neg if wrap && self.single() == Some(i64::MIN) => self,
            Unary::Neg if wrap && !self.excludes(i64::MIN) => Self::WORD,
            Unary::Neg => Self {
                min: self.max.and_then(i64::checked_neg),
                max: self.min.and_then(i64::checked_neg),
            },
        }
    }

    pub fn binary(self, op: Binary, b: Self, policy: Policy) -> Self {
        use Binary::*;
        let wrap = policy.wrap();
        if let (Some(x), Some(y)) = (self.single(), b.single())
            && let Some(value) = eval_integer(op, x, y, policy)
        {
            return Self::point(value);
        }
        if let Some(domain) = self.single().and_then(|x| Growth::argument(op, x))
            && let Some(bounds) = domain.image(b)
        {
            return bounds;
        }
        let both = self.word() && b.word();
        let lo = self.min;
        let hi = self.max;
        let result = match op {
            Add => Self {
                min: lo.zip(b.min).and_then(|(x, y)| x.checked_add(y)),
                max: hi.zip(b.max).and_then(|(x, y)| x.checked_add(y)),
            },
            Sub => Self {
                min: lo.zip(b.max).and_then(|(x, y)| x.checked_sub(y)),
                max: hi.zip(b.min).and_then(|(x, y)| x.checked_sub(y)),
            },
            Mul if both => {
                let mut low = i128::MAX;
                let mut high = i128::MIN;
                for x in [lo.unwrap(), hi.unwrap()] {
                    for y in [b.min.unwrap(), b.max.unwrap()] {
                        let p = i128::from(x) * i128::from(y);
                        low = low.min(p);
                        high = high.max(p);
                    }
                }
                Self {
                    min: low.try_into().ok(),
                    max: high.try_into().ok(),
                }
            }
            Rem if b.min.is_some_and(|m| m > 0) => Self {
                min: Some(0),
                max: b.max.map(|m| m - 1),
            },
            Rem if b.max.is_some_and(|m| m < 0) => Self {
                min: b.min.map(|m| m + 1),
                max: Some(0),
            },
            And if b.min.is_some_and(|m| m >= 0) => Self {
                min: Some(0),
                max: b.max,
            },
            And if self.min.is_some_and(|m| m >= 0) => Self {
                min: Some(0),
                max: hi,
            },
            FloorDiv if lo.is_some_and(|v| v >= 0) && b.min.is_some_and(|v| v > 0) => Self {
                min: Some(b.max.map_or(0, |m| lo.unwrap() / m)),
                max: hi.map(|x| x / b.min.unwrap()),
            },
            FloorDiv if both && (self.excludes(i64::MIN) || b.excludes(-1)) => Self::WORD,
            Xor | Or | And | Rem if both => Self::WORD,
            Shr if self.word() => Self::WORD,
            _ => Self::full(wrap),
        };
        if wrap && !result.word() {
            Self::WORD
        } else {
            result
        }
    }

    /// Intersect with an integer comparison on a taken edge. Missing
    /// endpoints mean infinity. Strict bounds outside i64 stay open.
    pub fn constrained(mut self, op: Compare, truth: bool, peer: Self) -> Option<Self> {
        use Compare::*;
        let (lo, hi) = match (op, truth) {
            (Eq, true) | (Ne, false) => (peer.min, peer.max),
            // Excluding an endpoint preserves convexity. Interior holes
            // would require a disjunction. Never wrap an extreme bound.
            (Ne, true) | (Eq, false) if let Some(x) = peer.single() => {
                if self.single() == Some(x) {
                    return None;
                }
                if self.min == Some(x) {
                    (x.checked_add(1), None)
                } else if self.max == Some(x) {
                    (None, x.checked_sub(1))
                } else {
                    return Some(self);
                }
            }
            (Lt, true) | (Ge, false) => (None, peer.max.and_then(|x| x.checked_sub(1))),
            (Le, true) | (Gt, false) => (None, peer.max),
            (Gt, true) | (Le, false) => (peer.min.and_then(|x| x.checked_add(1)), None),
            (Ge, true) | (Lt, false) => (peer.min, None),
            _ => return Some(self),
        };
        if let Some(x) = lo {
            self.min = Some(self.min.map_or(x, |y| x.max(y)))
        }
        if let Some(x) = hi {
            self.max = Some(self.max.map_or(x, |y| x.min(y)))
        }
        (!self.min.zip(self.max).is_some_and(|(l, h)| l > h)).then_some(self)
    }

    pub fn compare(self, op: Compare, b: Self) -> Option<bool> {
        use Compare::*;
        let less = |a: Self, b: Self| {
            if a.max.zip(b.min).is_some_and(|(x, y)| x < y) {
                Some(true)
            } else if a.min.zip(b.max).is_some_and(|(x, y)| x >= y) {
                Some(false)
            } else {
                None
            }
        };
        match op {
            Lt => less(self, b),
            Gt => less(b, self),
            Le => less(b, self).map(|x| !x),
            Ge => less(self, b).map(|x| !x),
            Eq | Ne if less(self, b) == Some(true) || less(b, self) == Some(true) => Some(op == Ne),
            Eq | Ne => self
                .single()
                .zip(b.single())
                .map(|(x, y)| (x == y) == (op == Eq)),
            _ => None,
        }
    }

    /// Bound the values delivered by range(), independent of the cursor ABI.
    pub fn range(first: Self, stop: Self, step: Self) -> Self {
        if step.min.is_some_and(|m| m > 0) {
            let max = stop.max.and_then(|x| x.checked_sub(1));
            if !first.min.zip(max).is_some_and(|(a, b)| a > b) {
                return Self {
                    min: first.min,
                    max,
                };
            }
        } else if step.max.is_some_and(|m| m < 0) {
            let min = stop.min.and_then(|x| x.checked_add(1));
            if !min.zip(first.max).is_some_and(|(a, b)| a > b) {
                return Self {
                    min,
                    max: first.max,
                };
            }
        }
        first.union(stop, false, false)
    }
}

/// Evaluate only defined integer results. None retains a dynamic exceptional,
/// float or arbitrary-precision path.
pub fn eval_integer(op: Binary, a: i64, b: i64, policy: Policy) -> Option<i64> {
    use Binary::*;
    let wrap = policy.wrap();
    let reduce = |n: i128| {
        if wrap {
            Some(n as i64)
        } else {
            n.try_into().ok()
        }
    };
    match op {
        Add => reduce(i128::from(a) + i128::from(b)),
        Sub => reduce(i128::from(a) - i128::from(b)),
        Mul => reduce(i128::from(a) * i128::from(b)),
        FloorDiv | Rem if b != 0 => {
            let (x, y) = (i128::from(a), i128::from(b));
            let (mut q, mut r) = (x / y, x % y);
            if r != 0 && (r < 0) != (y < 0) {
                q -= 1;
                r += y;
            }
            reduce(if op == Rem { r } else { q })
        }
        And => Some(a & b),
        Or => Some(a | b),
        Xor => Some(a ^ b),
        Shl if (0..64).contains(&b) => reduce(i128::from(a) << b),
        Shl if b >= 64 && (wrap || a == 0) => Some(0),
        Shr if b >= 0 => Some(a >> b.min(63)),
        Pow if b >= 0 => {
            let mut base = a;
            let mut n = b;
            let mut result = 1i64;
            while n > 0 {
                if n & 1 != 0 {
                    result = reduce(i128::from(result) * i128::from(base))?;
                }
                n >>= 1;
                if n > 0 {
                    base = reduce(i128::from(base) * i128::from(base))?;
                }
            }
            Some(result)
        }
        _ => None,
    }
}

/// Input is a syntactically validated, unsigned Python integer literal.
/// Ruff canonicalizes small numbers and may preserve the original spelling
/// for arbitrarily long ones. Consume every digit even in wrapping mode.
pub fn literal_word(raw: &str, policy: Policy) -> Option<i64> {
    let (base, digits) = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => (16, &raw[2..]),
        [b'0', b'o' | b'O', ..] => (8, &raw[2..]),
        [b'0', b'b' | b'B', ..] => (2, &raw[2..]),
        _ => (10, raw),
    };
    let mut value = 0i64;
    for c in digits.chars().filter(|&c| c != '_') {
        let digit = i64::from(c.to_digit(base)?);
        value = if policy.wrap() {
            value.wrapping_mul(i64::from(base)).wrapping_add(digit)
        } else {
            value.checked_mul(i64::from(base))?.checked_add(digit)?
        };
    }
    Some(value)
}

/// Operations monotone on a nonnegative integer argument. The optional
/// guard and the unconditional transfer share one exact domain. An
/// explicit wrapping policy cannot justify this monotonicity past it.
#[derive(Clone, Copy, Debug)]
pub enum Growth {
    Factorial,
    Power(i64),
    Shift(i64),
}
impl Growth {
    pub fn argument(op: Binary, base: i64) -> Option<Self> {
        match op {
            Binary::Pow if base >= 2 => Some(Self::Power(base)),
            Binary::Shl if base >= 1 => Some(Self::Shift(base)),
            _ => None,
        }
    }
    pub fn max_word_input(self) -> u32 {
        match self {
            Self::Factorial => 20,
            Self::Shift(x) => x.leading_zeros().saturating_sub(1),
            Self::Power(x) if x >= 2 => i64::MAX.ilog(x),
            _ => 0,
        }
    }
    fn at(self, n: u32) -> Option<i64> {
        match self {
            Self::Factorial if n <= 20 => Some((1..=i64::from(n)).product()),
            Self::Power(base) if base >= 2 => base.checked_pow(n),
            Self::Shift(base) if base >= 1 && n <= self.max_word_input() => base.checked_shl(n),
            _ => None,
        }
    }
    pub fn image(self, input: Interval) -> Option<Interval> {
        let lo = input.min?.try_into().ok()?;
        let hi = input.max?.try_into().ok()?;
        if hi > self.max_word_input() || lo > hi {
            return None;
        }
        Some(Interval::new(self.at(lo)?, self.at(hi)?))
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;

    #[test]
    fn a_remaining_unit_of_headroom_survives_until_exceeded() {
        let mut cell = Interval::new(-5, 5);
        for (incoming, expected) in [
            (
                Interval::new(-6, 6),
                Interval::new(i64::MIN + 1, i64::MAX - 1),
            ),
            (
                Interval::new(0, 9),
                Interval::new(i64::MIN + 1, i64::MAX - 1),
            ),
            (
                Interval::new(0, i64::MAX),
                Interval::new(i64::MIN + 1, i64::MAX),
            ),
            (Interval::point(i64::MIN), Interval::WORD),
            (Interval::ALL, Interval::ALL),
            (Interval::point(4), Interval::ALL),
        ] {
            cell = cell.widen_storage(cell.union(incoming, false, false), false);
            assert_eq!(cell, expected);
        }
    }
}
