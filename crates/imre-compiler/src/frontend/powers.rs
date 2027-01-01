//! Native power with statically known result types.

use super::*;
use ruff_python_ast::UnaryOp;

/// A negative finite base can produce a complex value. A sum of
/// squares cannot. Only accept two reads of the same scalar local,
/// never two independent calls or loads from a mutable field.
fn nonnegative(value: &Expr) -> bool {
    if value.ty != Type::Float {
        return false;
    }
    match &value.kind {
        ExprKind::Float(x) => *x >= 0.0,
        ExprKind::Builtin(Builtin::Abs, _) => true,
        ExprKind::Binary(Binary::Add, a, b, _) => nonnegative(a) && nonnegative(b),
        ExprKind::Binary(Binary::Multiply, a, b, _) => {
            matches!((&a.kind, &b.kind), (ExprKind::Local(i), ExprKind::Local(j)) if i == j)
                || (nonnegative(a) && nonnegative(b))
        }
        _ => false,
    }
}

fn finite_constant(value: &Expr) -> bool {
    let atom = match &value.kind {
        ExprKind::Unary(UnaryOp::USub | UnaryOp::UAdd, inner) => &inner.kind,
        other => other,
    };
    matches!(atom, ExprKind::Float(x) if x.is_finite())
}

/// As in CPython, bound work by estimating the bit length before exponentiating.
pub(super) fn constant_integer_power(base: &Expr, exponent: &Expr) -> Option<Expr> {
    let base = base.tagged_integer_literal()?;
    let exponent = u32::try_from(exponent.tagged_integer_literal()?).ok()?;
    let bits = u64::BITS - base.unsigned_abs().leading_zeros();
    if bits.saturating_mul(exponent) > i128::BITS {
        return None;
    }
    Some(Expr {
        ty: Type::Int,
        kind: ExprKind::Int(i128::from(base).checked_pow(exponent)?.to_string()),
    })
}

/// Python bools participate in arithmetic as zero and one.
pub(super) fn integer(value: Expr) -> Expr {
    if value.ty == Type::Bool {
        Expr {
            ty: Type::Int,
            kind: ExprKind::Builtin(Builtin::Int(None), vec![value]),
        }
    } else {
        value
    }
}

impl Checker<'_> {
    /// A partial's exponent can vary at each invocation. Preserve the exact
    /// integer result and only select floating point for a negative exponent.
    pub(super) fn integer_power_callback(&mut self, node: &impl Ranged) -> Result<Expr, String> {
        if let Some(callback) = self.helpers.integer_power.borrow().as_ref() {
            return Ok(callback.clone());
        }
        let parameters = vec![Type::Int, Type::Int];
        let returns = self.types.int_or_float();
        let exponent = Expr::local(1, Type::Int);
        let negative = Expr {
            ty: Type::Bool,
            kind: ExprKind::Compare(
                vec![exponent.clone(), Expr::integer(0)],
                vec![ast::CmpOp::Lt],
            ),
        };
        let power = |op, ty| Expr {
            ty,
            kind: ExprKind::Builtin(op, vec![Expr::local(0, Type::Int), exponent.clone()]),
        };
        let result = Expr {
            ty: returns,
            kind: ExprKind::Conditional(
                Box::new(negative),
                Box::new(self.coerce(
                    power(Builtin::NegativeIntegerPower, Type::Float),
                    returns,
                    node,
                )?),
                Box::new(self.coerce(power(Builtin::IntegerPower, Type::Int), returns, node)?),
            ),
        };
        let function = self.returning_adapter(parameters.clone(), returns, result, HashSet::new());
        let callable = Expr {
            ty: self.types.callable(parameters, returns),
            kind: ExprKind::Callable {
                function,
                receiver: None,
            },
        };
        // All partials retain the same function object, even across call sites.
        let callback = Expr {
            ty: callable.ty,
            kind: ExprKind::Builtin(Builtin::StaticFunction(function), vec![callable]),
        };
        self.helpers.integer_power.replace(Some(callback.clone()));
        Ok(callback)
    }

    pub(super) fn power_operation(
        &self,
        base: &Expr,
        exponent: &Expr,
        modular: bool,
        node: &impl Ranged,
    ) -> Result<(Builtin, Type), String> {
        if !modular && base.ty == Type::Float && exponent.ty == Type::Int {
            return Ok((Builtin::FloatIntegerPower, Type::Float));
        }
        if !modular && nonnegative(base) && finite_constant(exponent) {
            return Ok((Builtin::NonnegativePower, Type::Float));
        }
        if !matches!(base.ty, Type::Int | Type::Bool)
            || !matches!(exponent.ty, Type::Int | Type::Bool)
        {
            return Err(error(
                self.source,
                node,
                "native power requires integer operands or a float base with an int exponent and no modulus",
            ));
        }
        if modular {
            return Ok((Builtin::ModularPower, Type::Int));
        }
        let negative = match &exponent.kind {
            ExprKind::Int(value) => value.starts_with('-'),
            ExprKind::Unary(UnaryOp::USub, value) if let ExprKind::Int(integer) = &value.kind => {
                integer != "0" && !integer.starts_with('-')
            }
            ExprKind::Builtin(Builtin::Len | Builtin::Abs, _) => false,
            _ if exponent.ty == Type::Bool => false,
            _ if power_bounds::nonnegative(self, node.range()).is_some() => false,
            _ => {
                return Err(error(
                    self.source,
                    node,
                    "power without a modulus needs a known exponent sign to distinguish int and float results",
                ));
            }
        };
        Ok(if negative {
            (Builtin::NegativeIntegerPower, Type::Float)
        } else {
            (Builtin::IntegerPower, Type::Int)
        })
    }

    pub(super) fn pow_call(&mut self, call: ast::ExprCall<'_>) -> Result<Expr, String> {
        let params = ["base", "exp", "mod"].map(|name| Parameter {
            name: name.into(),
            ty: Type::Int,
            kind: ParameterKind::PositionalOrKeyword,
            default: (name == "mod").then_some(Expr::none()),
            sign_only: false,
        });
        let mut args = self.arguments_with(call, &params, None, |checker, _, argument| {
            checker.expr(argument)
        })?;
        let modulus = &args.values[args.order[2]];
        if !matches!(modulus.ty, Type::Int | Type::Bool | Type::None) {
            return Err(error(
                self.source,
                &call,
                "native integer power requires an integer modulus or None",
            ));
        }
        let (operation, ty) = self.power_operation(
            &args.values[args.order[0]],
            &args.values[args.order[1]],
            modulus.ty != Type::None,
            &call,
        )?;
        args.values = args.values.into_iter().map(integer).collect();
        Ok(self.ordered_builtin(operation, ty, args))
    }
}

#[test]
fn wide_literal_offsets_do_not_materialize_a_runtime_power() {
    let compile = |exponent| {
        crate::compile(
            &format!("def f(n: int) -> int:\n    return n - 2**{exponent}\nprint(f(1))\n"),
            &crate::CompileOptions::default(),
        )
        .unwrap()
    };
    let small = compile(63);
    assert!(!small.contains("call i64 @imre_int_pow("));
    assert!(small.contains("call i64 @imre_int_offset("));
    assert!(compile(1_000_000_000).contains("call i64 @imre_int_pow("));
}
