//! Fast paths over the two components of a non-escaping complex value.
//! Keep IEEE arithmetic strict. A checked runtime call owns all exceptions.

use super::{Builtin, Compare, Emitter, Expr, ExprKind, Type, Value};
use crate::ir::ScalarMath;

fn constant(value: f64) -> String {
    format!("0x{:016X}", value.to_bits())
}

impl Emitter<'_, '_> {
    pub(super) fn complex_square_part(&mut self, op: ScalarMath, x: &Value, y: &Value) -> Value {
        // 2^500 leaves enough exponent for two products and their sum.
        let a = &x.operand;
        let b = &y.operand;
        let small = |e: &mut Self, component: &str| {
            let abs = e.instruction(format!("call double @llvm.fabs.f64(double {component})"));
            e.instruction(format!("fcmp olt double {abs}, 0x5F30000000000000"))
        };
        let ax = small(self, a);
        let ay = small(self, b);
        let safe = self.instruction(format!("and i1 {ax}, {ay}"));
        self.select_value(
            |e, yes, no| e.body.conditional(&safe, yes, no, Some(true)),
            |e| {
                let xx = e.instruction(format!("fmul double {a}, {a}"));
                let yy = e.instruction(format!("fmul double {b}, {b}"));
                let real = e.instruction(format!("fsub double {xx}, {yy}"));
                // Integer power includes the final multiplication by 1+0j.
                // Finite squares are nonnegative, and their difference can
                // only be +0 when it vanishes. Subtracting either signed
                // zero from that result leaves it unchanged. The imaginary
                // part can be -0, so keep the sign of the other product.
                let operand = if matches!(op, ScalarMath::SquareReal) {
                    real
                } else {
                    let xy = e.instruction(format!("fmul double {a}, {b}"));
                    let imag = e.instruction(format!("fadd double {xy}, {xy}"));
                    let z = e.instruction(format!(
                        "call double @llvm.copysign.f64(double 0.0, double {real})"
                    ));
                    e.instruction(format!("fadd double {imag}, {z}"))
                };
                Value {
                    ty: Type::Float,
                    operand,
                    small_integer: false,
                }
            },
            |e| e.call(op.signature().0, Type::Float, &[x, y]),
        )
    }

    /// Bound the norm before asking libm for its rounded value. At a normal
    /// positive threshold each of the products, sum and threshold square
    /// contributes at most one rounding. Keep a much wider band (2^-32
    /// relative) for libm. Any NaN, infinity or overflow also takes that path.
    pub(super) fn complex_magnitude_test(
        &mut self,
        left: &Expr,
        right: &Expr,
        op: Compare,
    ) -> Option<Value> {
        let ExprKind::Builtin(Builtin::ScalarMath(ScalarMath::ComplexAbs), args) = &left.kind
        else {
            return None;
        };
        let [x, y] = args.as_slice() else { return None };
        let (ExprKind::Local(xs), ExprKind::Local(ys)) = (&x.kind, &y.kind) else {
            return None;
        };
        let lower = match op {
            Compare::Less | Compare::LessEqual => true,
            Compare::Greater | Compare::GreaterEqual => false,
            _ => return None,
        };
        let limit = match right.kind {
            ExprKind::Float(f) => f,
            _ => {
                let n = right.tagged_integer_literal()?;
                if !(1..=1 << 53).contains(&n) {
                    return None;
                }
                n as f64
            }
        };
        if !(1e-120..=1e120).contains(&limit) {
            return None;
        }
        let x = self.borrow_slot(*xs);
        let y = self.borrow_slot(*ys);
        let square = |e: &mut Self, v: &str| e.instruction(format!("fmul double {v}, {v}"));
        let xx = square(self, &x.operand);
        let yy = square(self, &y.operand);
        let sum = self.instruction(format!("fadd double {xx}, {yy}"));
        let lo = constant(limit * limit * (1.0 - 2f64.powi(-32)));
        let hi = constant(limit * limit * (1.0 + 2f64.powi(-32)));
        let inside = self.instruction(format!("fcmp olt double {sum}, {lo}"));
        Some(self.select_value(
            |e, yes, no| {
                // An ordered comparison below a finite limit also proves
                // finiteness. Check for overflow only on the other path.
                let check_high = e.label();
                e.body.conditional(&inside, yes, &check_high, Some(true));
                e.start(&check_high);
                let outside = e.instruction(format!("fcmp ogt double {sum}, {hi}"));
                let finite = e.instruction(format!("fcmp olt double {sum}, 0x7FF0000000000000"));
                let safe = e.instruction(format!("and i1 {finite}, {outside}"));
                e.body.conditional(&safe, yes, no, Some(true));
            },
            |e| {
                Value::condition(if lower {
                    inside.clone()
                } else {
                    e.instruction(format!("xor i1 {inside}, true"))
                })
            },
            |e| {
                let magnitude = e.call("imre_complex_abs", Type::Float, &[&x, &y]);
                let bound = Value {
                    ty: Type::Float,
                    operand: constant(limit),
                    small_integer: false,
                };
                e.compare(op, &magnitude, &bound)
            },
        ))
    }
}
