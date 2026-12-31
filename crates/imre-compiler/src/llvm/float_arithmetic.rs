//! Lower the ordinary cases to strict binary64 operations. The runtime still
//! owns conversion overflow, domain diagnostics and zero-division behavior.

use super::{Builtin, Emitter, Expr, ExprKind, Type, Value};
use imre_ast::statistics::Statistic;

fn float(operand: String) -> Value {
    Value {
        operand,
        ty: Type::Float,
        small_integer: false,
    }
}

impl Emitter<'_, '_> {
    /// A unary statistic takes no second argument that could mutate the
    /// slice's original list between evaluating the bounds and reducing it.
    pub(super) fn sliced_moment(&mut self, op: Statistic, slice: &Expr) -> Option<Value> {
        use Statistic::*;
        let ExprKind::Builtin(Builtin::Slice, args) = &slice.kind else {
            return None;
        };
        let [list, start, stop, step] = args.as_slice() else {
            return None;
        };
        if self.plain_native
            || self.uses_threads
            || !self.module.source_frames.is_empty()
            || !matches!(op, Mean | FMean | Stdev | PStdev | Variance | PVariance)
            || self.module.types.element(list.ty) != Some(Type::Float)
            || !matches!(&step.kind, ExprKind::Absent(value) if matches!(value.kind, ExprKind::None))
        {
            return None;
        }
        // Keep the source live across both bounds, even if a bound changes
        // the caller's binding. Normalize against its length after both.
        let data = self.operand(list);
        let first = self.operand(start);
        let last = self.operand(stop);
        let bits = self.checked_instruction(format!(
            "call i64 @imre_sliced_moment(i32 {}, ptr {}, i64 {}, i64 {})",
            op as u32, data.value.operand, first.value.operand, last.value.operand,
        ));
        for operand in [&data, &first, &last] {
            self.release_operand(operand);
        }
        Some(self.decode_word(bits, Type::Float))
    }

    /// Only the ordered interval [-2^62, 2^62) fits a tagged integer.
    /// A conversion outside the i64 range (including NaN) would be poison.
    /// Keep the checked runtime call on the other edge for wide values,
    /// ValueError and OverflowError, at the original conversion site.
    pub(super) fn truncate_float(&mut self, value: &Value) -> Value {
        let fallback = |e: &mut Self| e.call("imre_float_int", Type::Int, &[value]);
        if self.plain_native {
            return fallback(self);
        }
        let x = &value.operand;
        let lower = self.instruction(format!("fcmp oge double {x}, 0xC3D0000000000000"));
        let upper = self.instruction(format!("fcmp olt double {x}, 0x43D0000000000000"));
        let fits = self.instruction(format!("and i1 {lower}, {upper}"));
        self.select_value(
            |e, yes, no| e.body.conditional(&fits, yes, no, Some(true)),
            |e| {
                let payload = e.instruction(format!("fptosi double {x} to i64"));
                let bits = e.instruction(format!("shl nsw i64 {payload}, 1"));
                Value {
                    operand: e.instruction(format!("or i64 {bits}, 1")),
                    ty: Type::Int,
                    small_integer: true,
                }
            },
            fallback,
        )
    }

    pub(super) fn promote_int_to_float(&mut self, value: &Value) -> Value {
        if value.ty != Type::Int {
            return value.clone();
        }
        let generic = |e: &mut Self| e.call("imre_int_float", Type::Float, &[value]);
        if self.plain_native {
            return generic(self);
        }
        let immediate = |e: &mut Self| {
            let n = e.instruction(format!("ashr i64 {}, 1", value.operand));
            float(e.instruction(format!("sitofp i64 {n} to double")))
        };
        if value.small_integer {
            return immediate(self);
        }
        let tagged = self.instruction(format!("trunc i64 {} to i1", value.operand));
        self.select_value(
            |e, yes, no| e.body.conditional(&tagged, yes, no, Some(true)),
            immediate,
            generic,
        )
    }

    pub(super) fn float_divide(&mut self, left: &str, right: &str) -> String {
        // Both signs of zero take the exceptional edge. Leave NaNs there as
        // well, so Python sees the same platform NaN behavior as the runtime.
        let nonzero = self.instruction(format!("fcmp one double {right}, 0.0"));
        self.select_value(
            |e, yes, no| e.body.conditional(&nonzero, yes, no, Some(true)),
            |e| float(e.instruction(format!("fdiv double {left}, {right}"))),
            |e| {
                float(e.checked_instruction(format!(
                    "call double @imre_float_divide(double {left}, double {right}, i32 0)"
                )))
            },
        )
        .operand
    }

    pub(super) fn float_unary(&mut self, symbol: &str, value: &Value) -> Value {
        let generic = |e: &mut Self| e.call(symbol, Type::Float, &[value]);
        if self.plain_native {
            return generic(self);
        }
        let x = &value.operand;
        let (operation, domain) = match symbol {
            "imre_float_sqrt" => (
                "sqrt",
                self.instruction(format!("fcmp oge double {x}, 0.0")),
            ),
            "imre_float_sin" | "imre_float_cos" => {
                let magnitude = self.instruction(format!("call double @llvm.fabs.f64(double {x})"));
                let finite =
                    self.instruction(format!("fcmp olt double {magnitude}, 0x7FF0000000000000"));
                (
                    if symbol == "imre_float_sin" {
                        "sin"
                    } else {
                        "cos"
                    },
                    finite,
                )
            }
            _ => return generic(self),
        };
        self.select_value(
            |e, yes, no| e.body.conditional(&domain, yes, no, Some(true)),
            |e| float(e.instruction(format!("call double @llvm.{operation}.f64(double {x})"))),
            generic,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompileOptions, compile};

    #[test]
    fn unaliased_contiguous_statistics_reuse_the_borrowed_slice() {
        let source = include_str!("../../../../tests/fixtures/primitives/sliced_moments.py");
        for plain_native in [false, true] {
            let llvm = compile(
                source,
                &CompileOptions {
                    plain_native,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                llvm.matches("call i64 @imre_sliced_moment(").count(),
                if plain_native { 0 } else { 7 }
            );
            assert_eq!(
                llvm.matches("call ptr @imre_seq_slice(").count(),
                if plain_native { 10 } else { 3 }
            );
        }
    }

    #[test]
    fn float_conversion_keeps_the_runtime_exception_path() {
        let source = "def truncate(x: float) -> int:\n    return int(x)\nprint(truncate(-2.8))\n";
        for plain_native in [true, false] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            assert!(llvm.contains("call i64 @imre_float_int("));
            assert_eq!(llvm.contains("fptosi double"), !plain_native);
            assert_eq!(llvm.contains("0xC3D0000000000000"), !plain_native);
            assert_eq!(llvm.contains("0x43D0000000000000"), !plain_native);
        }
    }

    #[test]
    fn guarded_float_ops_preserve_checked_edges() {
        let source = "from math import sin, cos, sqrt
def f(x: float, n: int) -> float:
    return (sin(x) + cos(x) + sqrt(x)) / float(n)
print(f(4.0, 2))
";
        for plain_native in [true, false] {
            let options = CompileOptions {
                plain_native,
                ..Default::default()
            };
            let llvm = compile(source, &options).unwrap();
            for op in ["sin", "cos", "sqrt"] {
                assert!(llvm.contains(&format!("call double @imre_float_{op}(")));
                assert_eq!(
                    llvm.contains(&format!("call double @llvm.{op}.f64(")),
                    !plain_native
                );
            }
            assert!(llvm.contains("call double @imre_int_float("));
            assert!(llvm.contains("call double @imre_float_divide("));
            assert_eq!(llvm.contains("fdiv double"), !plain_native);
            assert_eq!(llvm.contains("sitofp i64"), !plain_native);
        }
    }
}
