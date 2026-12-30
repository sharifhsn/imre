//! Strength reduction for a bounded divisor from the factorial table.
use super::{Binary, Expr, Frame, Worker};
use std::fmt::Write;

// For d >= 2, choose s so d < 4 * 2^s and m = ceil(2^(64+s) / d)
// fits one word. For 0 <= a < 2^62 the upward error of a*m/2^(64+s)
// relative to a/d is strictly less than 1/d. It therefore cannot reach
// the next integer, even when a % d == d - 1. Zero denotes division by 1.
fn reciprocal(d: u64) -> (u64, u32) {
    if d == 1 {
        return (0, 0);
    }
    let shift = d.ilog2() - 1;
    let scale = 1u128 << (64 + shift);
    (scale.div_ceil(u128::from(d)) as u64, shift)
}

pub(super) fn table() -> String {
    let mut data =
        String::from("@imre_factorial_reciprocals = private unnamed_addr constant [42 x i64] [\n");
    let mut d = 1;
    for n in 0..=20 {
        d *= n.max(1);
        let (multiplier, shift) = reciprocal(d);
        let comma = if n == 20 { "" } else { "," };
        writeln!(data, "  i64 {multiplier}, i64 {shift}{comma} ; {n}!").unwrap();
    }
    data.push_str("], align 16\n");
    data
}

impl Worker {
    pub(super) fn factorial(
        &mut self,
        frame: &mut Frame<'_>,
        args: &[Expr],
    ) -> Option<(String, String)> {
        let [arg] = args else { return None };
        let n = self.expr(frame, arg)?;
        let fits = self.ir.instruction(format!("icmp ult i64 {n}, 21"));
        self.guard(&fits);
        self.factorials = true;
        let address = self.ir.instruction(format!(
            "getelementptr inbounds [21 x i64], ptr @imre_small_factorials, i64 0, i64 {n}"
        ));
        let word = self.load(&address);
        Some((self.ir.instruction(format!("lshr i64 {word}, 1")), n))
    }

    pub(super) fn divide_factorial(&mut self, a: &str, b: &str, index: &str, op: Binary) -> String {
        self.reciprocals = true;
        let at = self.ir.instruction(format!("shl nuw i64 {index}, 1"));
        let address = self.ir.instruction(format!(
            "getelementptr inbounds [42 x i64], ptr @imre_factorial_reciprocals, i64 0, i64 {at}"
        ));
        let m = self.load(&address);
        let offset = self
            .ir
            .instruction(format!("getelementptr inbounds i64, ptr {address}, i64 1"));
        let shift = self.load(&offset);
        let one = self.ir.instruction(format!("icmp eq i64 {m}, 0"));
        let a128 = self.ir.instruction(format!("zext i64 {a} to i128"));
        let m128 = self.ir.instruction(format!("zext i64 {m} to i128"));
        let product = self.ir.instruction(format!("mul nuw i128 {a128}, {m128}"));
        let high = self.ir.instruction(format!("lshr i128 {product}, 64"));
        let word = self.ir.instruction(format!("trunc i128 {high} to i64"));
        let scaled = self.ir.instruction(format!("lshr i64 {word}, {shift}"));
        let quotient = self
            .ir
            .instruction(format!("select i1 {one}, i64 {a}, i64 {scaled}"));
        if op == Binary::Modulo {
            let used = self.ir.instruction(format!("mul nuw i64 {quotient}, {b}"));
            self.ir.instruction(format!("sub nuw i64 {a}, {used}"))
        } else {
            quotient
        }
    }
}

#[cfg(test)]
mod tests {
    use super::reciprocal;

    #[test]
    fn positive_divisors_are_exact_at_the_ends_of_quotient_intervals() {
        let max = (1u64 << 62) - 1;
        let mut d = 1u64;
        for n in 0..=20 {
            d *= n.max(1);
            let (m, s) = reciprocal(d);
            for a in [
                0,
                1,
                d - 1,
                d,
                d + 1,
                max - 1,
                max,
                max / d * d - 1,
                max / d * d,
            ] {
                let q = if m == 0 {
                    a
                } else {
                    ((u128::from(a) * u128::from(m)) >> (64 + s)) as u64
                };
                assert_eq!(q, a / d, "{a} // {n}!");
                assert_eq!(a - q * d, a % d);
            }
        }
    }
}
