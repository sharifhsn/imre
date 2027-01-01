//! Semantic choices shared by checking, IR rewrites, lowering and object caches.
//!
//! Keep eligibility proofs independent of permission to change program results.
//! Every non-default policy must be part of the serialized cache key.

pub(crate) mod arrays;
pub(crate) mod fields;
pub(crate) mod words;
use crate::ir::{Binary, Expr, ExprKind, Type, WrappingOp};

/// Source-level integer semantics. This is independent of optimization level.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IntegerSemantics {
    /// Use exact Python integers unless the operation is proven to fit.
    #[default]
    Python,
    /// Reduce signed integer arithmetic modulo 2^64.
    Wrap64,
}

/// Explicit permissions for changes that can affect observable program behavior.
/// Keep this value free of code generation flags such as opt-level or ASan.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct OptimizationPolicy {
    pub integers: IntegerSemantics,
}

impl OptimizationPolicy {
    pub const fn wraps_integers(self) -> bool {
        matches!(self.integers, IntegerSemantics::Wrap64)
    }

    /// Only decide after Python operator dispatch and numeric promotion.
    /// The same selection applies to ordinary expressions and augmented stores.
    pub(crate) fn arithmetic(self, op: Binary, result: Type) -> Binary {
        if result != Type::Int || !self.wraps_integers() {
            return op;
        }
        match op {
            Binary::Add => Binary::Wrap64(WrappingOp::Add),
            Binary::Subtract => Binary::Wrap64(WrappingOp::Subtract),
            Binary::Multiply => Binary::Wrap64(WrappingOp::Multiply),
            Binary::FloorDivide => Binary::Wrap64(WrappingOp::FloorDivide),
            Binary::LeftShift => Binary::Wrap64(WrappingOp::LeftShift),
            _ => op,
        }
    }
}

/// Canonical signed decimal text used by the native IR. Validate syntax and
/// enforce the source digit limit before this point. Avoid materializing a
/// big integer just to truncate it again.
fn reduce_integer(text: &mut String) {
    if text.parse::<i64>().is_ok() {
        return;
    }
    let digits = text.strip_prefix('-').unwrap_or(text);
    let word = digits.bytes().fold(0_i64, |v, digit| {
        debug_assert!(digit.is_ascii_digit());
        v.wrapping_mul(10).wrapping_add(i64::from(digit - b'0'))
    });
    *text = if text.starts_with('-') {
        word.wrapping_neg()
    } else {
        word
    }
    .to_string();
}

impl OptimizationPolicy {
    /// Make the sign visible to type selection (notably int ** int).
    pub(crate) fn literal(self, mut value: Expr) -> Expr {
        if self.wraps_integers()
            && let ExprKind::Int(text) = &mut value.kind
        {
            reduce_integer(text);
        }
        value
    }

    /// Defaults, synthesized expressions (e.g. divmod), and nested scopes
    /// bypass source operator dispatch. Establish the same invariant before
    /// any range or affine analysis can assume unbounded signed arithmetic.
    pub(crate) fn normalize(self, module: &mut crate::ir::Module) {
        if !self.wraps_integers() {
            return;
        }
        for function in module
            .functions
            .iter_mut()
            .chain(std::iter::once(&mut module.entry))
        {
            crate::ir::walk_expressions_mut(&mut function.body, &mut |expr| match &mut expr.kind {
                ExprKind::Int(text) => reduce_integer(text),
                ExprKind::Unary(ruff_python_ast::UnaryOp::USub, input) if expr.ty == Type::Int => {
                    let rhs = std::mem::replace(input, Box::new(Expr::none()));
                    expr.kind = ExprKind::Binary(
                        Binary::Wrap64(WrappingOp::Subtract),
                        Box::new(Expr::integer(0)),
                        rhs,
                        None,
                    );
                }
                ExprKind::Binary(op @ (Binary::FloorDivide | Binary::LeftShift), ..) => {
                    *op = self.arithmetic(*op, expr.ty);
                }
                _ => {}
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_signed_literals() {
        for (input, want) in [
            ("9223372036854775808", i64::MIN),
            ("-9223372036854775808", i64::MIN),
            ("-9223372036854775809", i64::MAX),
            ("-18446744073709551617", -1),
            ("340282366920938463463374607431768211457", 1),
        ] {
            let mut text = input.to_owned();
            reduce_integer(&mut text);
            assert_eq!(text, want.to_string());
        }
    }

    fn wrapped(source: &str) -> String {
        let options = crate::CompileOptions {
            policy: OptimizationPolicy {
                integers: IntegerSemantics::Wrap64,
            },
            ..Default::default()
        };
        crate::compile(source, &options).unwrap()
    }

    #[test]
    fn machine_integer_chain_has_a_single_result_boundary() {
        let ir = wrapped(
            "def mix(x:int,y:int)->int:\n    return ((x*y-x) ^ (x + y)) << y\nprint(mix(2,3))\n",
        );
        let body = ir
            .split("@fn_0(")
            .nth(1)
            .unwrap()
            .split("\n}")
            .next()
            .unwrap();
        assert_eq!(body.matches("call i64 @wrap_word(").count(), 1, "{body}");
        assert!(body.contains("call i64 @fn_0.words("));
        let body = ir
            .split_once("define internal i64 @fn_0.words(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(body.contains("call void @imre_i64_negative_shift()"));
        for conversion in ["@wrap_word(", "@low_word(", "@imre_int_"] {
            assert!(!body.contains(conversion), "{body}");
        }
        assert!(!body.contains("call i64 @imre_int_binary("));
        assert!(!body.contains("mul nsw i64"));
        assert!(body.contains("and i64") && body.contains(", 63"));
    }

    #[test]
    fn isolated_tagged_update_has_a_wrapping_wide_path() {
        let ir = wrapped(
            "def update(x:int,y:int,label:str)->int:\n    print(label)\n    return x+y\nprint(update(1,2,'sum'))\n",
        );
        let helper = ir
            .split_once("define internal i64 @int_word_add(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(helper.contains("llvm.sadd.with.overflow.i64"));
        assert!(helper.contains("add i64 %x_wide, %y_wide"));
        assert!(!helper.contains("poison") && !helper.contains("imre_int_binary"));
    }

    #[test]
    fn local_integer_loops_call_each_other_without_materializing_handles() {
        let source = "def step(x:int,y:int)->int:\n    return x*3+y\ndef check(n:int)->bool:\n    x=0\n    for i in range(n):\n        x=step(y=i,x=x)\n    return x<0\nprint(check(30))\n";
        let ir = wrapped(source);
        let body = ir
            .split_once("define internal i1 @fn_1.words(")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(body.contains("call i64 @fn_0.words("), "{body}");
        for conversion in ["@wrap_word(", "@low_word(", "@imre_int_"] {
            assert!(!body.contains(conversion), "{body}");
        }
        let python = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(!python.contains(".words("));
    }

    #[test]
    fn unsupported_callees_keep_the_checked_call_chain() {
        let ir = wrapped(
            "def outer(x:int)->int:\n    return display(x)+1\ndef display(x:int)->int:\n    print(x)\n    return x\nprint(outer(4))\n",
        );
        assert!(!ir.contains(".words("));
    }

    #[test]
    fn raw_conversions_and_power_bypass_big_integer_construction() {
        let source = "def parse(s:str,f:float)->int:\n    return int(s)**5 + int(f)\nprint(parse('42',3.5))\n";
        let ir = wrapped(source);
        for helper in ["imre_i64_parse", "imre_i64_from_float", "word_power"] {
            assert!(ir.contains(&format!("call i64 @{helper}(")), "{helper}");
        }
        assert!(!ir.contains("call i64 @imre_int_pow("));
        let python = crate::compile(source, &crate::CompileOptions::default()).unwrap();
        assert!(python.contains("call i64 @imre_int_pow("));
        assert!(!python.contains("call i64 @imre_i64_parse("));
    }
}
