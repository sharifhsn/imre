//! Direct math calls over fixed native numeric representations.
use super::*;
use ir::ScalarMath;

pub(super) fn float(x: f64) -> Expr {
    Expr {
        ty: Type::Float,
        kind: ExprKind::Float(x),
    }
}

pub(super) fn constant(name: &str) -> Option<Expr> {
    Some(float(match name {
        "math.pi" => std::f64::consts::PI,
        "math.e" => std::f64::consts::E,
        "math.tau" => std::f64::consts::TAU,
        "math.inf" => f64::INFINITY,
        "math.nan" => f64::NAN,
        _ => return None,
    }))
}

fn unary(ty: Type, op: Builtin, arg: Expr) -> Expr {
    Expr {
        ty,
        kind: ExprKind::Builtin(op, vec![arg]),
    }
}

pub(super) fn number(value: Expr, ty: Type) -> Option<Expr> {
    match (ty, value.ty) {
        (Type::Int, Type::Int | Type::Bool) => Some(powers::integer(value)),
        (Type::Float, Type::Float) => Some(value),
        (Type::Float, Type::Int | Type::Bool) => Some(unary(ty, Builtin::Float(None), value)),
        _ => None,
    }
}

fn scalar(op: ScalarMath, values: Vec<Expr>) -> Option<Expr> {
    let (_, inputs, ty) = op.signature();
    if inputs.len() != values.len() {
        return None;
    }
    let args = values
        .into_iter()
        .zip(inputs)
        .map(|(v, &t)| number(v, t))
        .collect::<Option<_>>()?;
    Some(Expr {
        ty,
        kind: ExprKind::Builtin(Builtin::ScalarMath(op), args),
    })
}

/// Select the scalar operation for a source-resolved math export.
fn unary_math_operation(member: &'static str) -> Option<Builtin> {
    Some(match member {
        "fabs" => Builtin::Abs,
        "sqrt" => Builtin::FloatUnary("imre_float_sqrt"),
        "sin" => Builtin::FloatUnary("imre_float_sin"),
        "cos" => Builtin::FloatUnary("imre_float_cos"),
        "asinh" | "cbrt" | "erf" | "tanh" => Builtin::FloatUnary(member),
        "acosh" => Builtin::FloatUnary("imre_float_acosh"),
        "atanh" => Builtin::FloatUnary("imre_float_atanh"),
        "cosh" => Builtin::FloatUnary("imre_float_cosh"),
        "exp" => Builtin::FloatUnary("imre_float_exp"),
        "log" => Builtin::FloatUnary("imre_float_log"),
        "log2" => Builtin::FloatUnary("imre_float_log2"),
        "sinh" => Builtin::FloatUnary("imre_float_sinh"),
        "tan" => Builtin::FloatUnary("imre_float_tan"),
        "ulp" => Builtin::FloatUnary("imre_float_ulp"),
        "exp2" => Builtin::FloatUnary("imre_float_exp2"),
        "expm1" => Builtin::FloatUnary("imre_float_expm1"),
        "gamma" => Builtin::FloatUnary("imre_float_gamma"),
        "lgamma" => Builtin::FloatUnary("imre_float_lgamma"),
        "log1p" => Builtin::FloatUnary("imre_float_log1p"),
        _ => return None,
    })
}

/// Integer logarithms use a scaled mantissa even when float(int) overflows.
pub(super) fn unary_float_builtin(op: Builtin, value: Expr) -> Option<Expr> {
    if matches!(value.ty, Type::Int | Type::Bool) {
        let logarithm = match op {
            Builtin::FloatUnary("imre_float_log") => Some(ScalarMath::IntLog),
            Builtin::FloatUnary("imre_float_log2") => Some(ScalarMath::IntLog2),
            Builtin::FloatUnary("imre_float_log10") => Some(ScalarMath::IntLog10),
            _ => None,
        };
        if let Some(log) = logarithm {
            return scalar(log, vec![value]);
        }
    }
    Some(unary(Type::Float, op, number(value, Type::Float)?))
}

impl Checker<'_> {
    pub(super) fn round_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        self.reject_builtin_keywords(call)?;
        let Some([value]) = call.arguments().args().as_array() else {
            return Err(error(
                self.source,
                &call,
                "native round requires a single float without ndigits",
            ));
        };
        let arg = self.expr(value)?;
        if arg.ty != Type::Float {
            return Err(error(self.source, &value, "native round requires a float"));
        }
        let rounded = unary(Type::Float, Builtin::FloatUnary("llvm.roundeven.f64"), arg);
        Ok(unary(Type::Int, Builtin::Int(None), rounded))
    }

    pub(super) fn scalar_math(
        &mut self,
        call: ast::ExprCall<'_>,
        name: &'static str,
    ) -> Result<Expr, String> {
        calls::reject_unpacking(call, self.source)?;
        if call.arguments().keywords().is_empty()
            && let Some([arg]) = call.arguments().args().as_array()
            && let Some(op) = name.strip_prefix("math.").and_then(unary_math_operation)
        {
            let value = self.expr(arg)?;
            if matches!(value.ty, Type::Union(_)) && value.ty == self.types.int_or_float() {
                // Preserve the integer-specific logarithms for values too large
                // for a float. Evaluate the source only once, including on error.
                let mut scope = calls::ArgumentScope::default();
                let held = scope.hold(self, value);
                let (test, integer, real) = self.protocol_members(&held, Type::Int, Type::Float);
                let yes = unary_float_builtin(op.clone(), integer).expect("integer math operand");
                let no = unary_float_builtin(op, real).expect("float math operand");
                return Ok(scope.finish(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Conditional(Box::new(test), Box::new(yes), Box::new(no)),
                }));
            }
            return unary_float_builtin(op, value)
                .ok_or_else(|| self.unsupported_builtin(name, &call));
        }
        // All Python operands run before any numeric conversion or keyword
        // reordering. In particular, float(huge_int) can raise.
        let mut scope = calls::ArgumentScope::default();
        let mut args = Vec::new();
        for arg in call.arguments().args() {
            let value = self.expr(arg)?;
            args.push(scope.hold(self, value));
        }
        let mut keywords = Vec::new();
        for kw in call.arguments().keywords() {
            let value = self.expr(kw.value())?;
            keywords.push((
                kw.arg().map(|id| id.as_str()).unwrap(),
                scope.hold(self, value),
            ));
        }
        let value = self
            .math_operands(name, args, keywords, &mut scope)
            .ok_or_else(|| self.unsupported_builtin(name, &call))?;
        Ok(scope.finish(value))
    }

    fn math_operands(
        &mut self,
        name: &str,
        mut args: Vec<Expr>,
        kws: Vec<(&str, Expr)>,
        scope: &mut calls::ArgumentScope,
    ) -> Option<Expr> {
        if name == "math.isclose" && args.len() <= 2 {
            let mut slots = [None, None, None, None];
            for (slot, value) in slots.iter_mut().zip(args) {
                *slot = Some(value);
            }
            for (key, value) in kws {
                let i = ["a", "b", "rel_tol", "abs_tol"]
                    .iter()
                    .position(|k| *k == key)?;
                if slots[i].replace(value).is_some() {
                    return None;
                }
            }
            let [a, b, rel, abs] = slots;
            return scalar(
                ScalarMath::IsClose,
                vec![
                    a?,
                    b?,
                    rel.unwrap_or_else(|| float(1e-9)),
                    abs.unwrap_or_else(|| float(0.0)),
                ],
            );
        }
        if name == "math.nextafter"
            && args.len() == 2
            && let [("steps", n)] = kws.as_slice()
        {
            if n.ty == Type::None {
                return scalar(ScalarMath::NextAfter, args);
            }
            args.push(n.clone());
            return scalar(ScalarMath::NextSteps, args);
        }
        if !kws.is_empty() {
            return None;
        }
        let op = match name {
            "math.atan2" => ScalarMath::Atan2,
            "math.copysign" => ScalarMath::CopySign,
            "math.fma" => ScalarMath::Fma,
            "math.isqrt" => ScalarMath::Isqrt,
            "math.ldexp" => ScalarMath::Ldexp,
            "math.nextafter" => ScalarMath::NextAfter,
            "math.pow" => ScalarMath::Pow,
            "math.remainder" => ScalarMath::Remainder,
            "math.log" if args.len() == 2 => {
                let log = |v| unary_float_builtin(Builtin::FloatUnary("imre_float_log"), v);
                let base = log(args.pop()?)?;
                let x = log(args.pop()?)?;
                return Some(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Binary(Binary::Divide, Box::new(x), Box::new(base), None),
                });
            }
            "math.gcd" | "math.lcm" => {
                let lcm = name == "math.lcm";
                let op = if lcm {
                    ScalarMath::Lcm
                } else {
                    ScalarMath::Gcd
                };
                let mut values = args.into_iter();
                let Some(first) = values.next() else {
                    return Some(Expr::integer(u8::from(lcm)));
                };
                let first = number(first, Type::Int)?;
                if values.len() == 0 {
                    return Some(unary(Type::Int, Builtin::Abs, first));
                }
                return values.try_fold(first, |prev, n| scalar(op, vec![prev, n]));
            }
            _ if args.len() == 1 => return self.math_projection(name, args.pop()?, scope),
            _ => return None,
        };
        scalar(op, args)
    }

    fn math_projection(
        &mut self,
        name: &str,
        arg: Expr,
        scope: &mut calls::ArgumentScope,
    ) -> Option<Expr> {
        if matches!(name, "math.ceil" | "math.floor" | "math.trunc") {
            if arg.ty != Type::Float {
                return number(arg, Type::Int);
            }
            let rounded = match name {
                "math.ceil" => unary(Type::Float, Builtin::FloatUnary("llvm.ceil.f64"), arg),
                "math.floor" => unary(Type::Float, Builtin::FloatUnary("llvm.floor.f64"), arg),
                _ => arg,
            };
            return Some(unary(Type::Int, Builtin::Int(None), rounded));
        }
        let x = scope.hold(self, number(arg, Type::Float)?);
        let (first, second, tail) = match name {
            "math.isfinite" | "math.isinf" | "math.isnan" => {
                let (left, cmp, right) = if name == "math.isnan" {
                    (x.clone(), CmpOp::NotEq, x)
                } else {
                    let cmp = if name == "math.isfinite" {
                        CmpOp::Lt
                    } else {
                        CmpOp::Eq
                    };
                    (
                        unary(Type::Float, Builtin::Abs, x),
                        cmp,
                        float(f64::INFINITY),
                    )
                };
                return Some(Expr {
                    ty: Type::Bool,
                    kind: ExprKind::Compare(vec![left, right], vec![cmp]),
                });
            }
            "math.frexp" => (Builtin::FrexpMantissa, Builtin::FrexpExponent, Type::Int),
            "math.modf" => (
                Builtin::FloatUnary("imre_float_fraction"),
                Builtin::FloatUnary("llvm.trunc.f64"),
                Type::Float,
            ),
            _ => return None,
        };
        Some(Expr {
            ty: self.types.tuple(vec![Type::Float, tail]),
            kind: ExprKind::Tuple(vec![
                unary(Type::Float, first, x.clone()),
                unary(tail, second, x),
            ]),
        })
    }
}
