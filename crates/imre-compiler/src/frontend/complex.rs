//! Unboxed arithmetic for private complex locals. A source name participates
//! in the ordinary definite-assignment and shadowing checks. Only its two
//! binary64 components have storage, and no aggregate crosses an ABI.

use super::*;
use ir::ScalarMath;

type Pair = [Expr; 2];

/// No implicit operation may use an aggregate (for example a closure capture,
/// an iterator target or a deletion). The lexical slot has no run-time value.
pub(super) fn finish(module: &mut ir::Module) -> StdResult<(), Report> {
    for function in module.functions.iter_mut().chain([&mut module.entry]) {
        if !function.locals.contains(&Type::PrivateComplex) {
            continue;
        }
        let (reads, writes) = function.local_uses();
        for (slot, ty) in function.locals.iter_mut().enumerate() {
            if *ty == Type::PrivateComplex {
                if reads[slot] != 0 || writes[slot] != 0 {
                    return Err(Report::from("a private complex value cannot escape"));
                }
                *ty = Type::None;
            }
        }
    }
    Ok(())
}

fn math_call(op: ScalarMath, args: Pair) -> Expr {
    Expr {
        ty: Type::Float,
        kind: ExprKind::Builtin(Builtin::ScalarMath(op), Vec::from(args)),
    }
}

impl Checker<'_> {
    pub(super) fn complex_source(&self, mut expr: ast::Expr<'_>) -> bool {
        loop {
            match expr.classify() {
                ast::ExprKind::Name(n) => {
                    return self
                        .names
                        .get(n.id())
                        .is_some_and(|slot| self.complex_pairs.contains_key(slot));
                }
                ast::ExprKind::NumberLiteral(n) => {
                    return matches!(n.value(), ast::Number::Complex { .. });
                }
                ast::ExprKind::Call(call) => {
                    return self.unshadowed_builtin(call.func(), "complex");
                }
                ast::ExprKind::UnaryOp(u) if matches!(u.op(), UnaryOp::USub | UnaryOp::UAdd) => {
                    expr = u.operand()
                }
                ast::ExprKind::BinOp(b)
                    if matches!(
                        b.op(),
                        ast::Operator::Add | ast::Operator::Sub | ast::Operator::Pow
                    ) =>
                {
                    expr = b.left()
                }
                _ => return false,
            }
        }
    }

    /// Snapshot both components before writing either destination. If the
    /// second conversion or a checked square raises, both old values survive.
    pub(super) fn assign_complex(
        &mut self,
        name: ast::ExprName<'_>,
        expr: ast::Expr<'_>,
        body: &mut Vec<Statement>,
    ) -> Result<(), String> {
        let mut setup = Vec::new();
        let pair = self.complex_pair(expr, &mut setup)?;
        let values = pair.map(|e| self.complex_temp(e, &mut setup));
        let id = name.id();
        let slot = self.declare(id, Type::PrivateComplex, &name)?;
        // The loop scan reserves a bound flag even for locals initialized
        // before the loop. Check definite assignment on each pair read.
        if self.locals[slot] != Type::PrivateComplex {
            return Err(self.unsupported_builtin("changing a complex local's type", &name));
        }
        let targets = if let Some(&slots) = self.complex_pairs.get(&slot) {
            slots
        } else {
            let slots = [self.hidden(Type::Float), self.hidden(Type::Float)];
            self.complex_pairs.insert(slot, slots);
            slots
        };
        self.assigned.insert(slot);
        body.extend(setup);
        for (slot, value) in targets.into_iter().zip(values) {
            body.push(Statement::Assign(slot, value));
        }
        Ok(())
    }

    fn complex_temp(&mut self, value: Expr, setup: &mut Vec<Statement>) -> Expr {
        let slot = self.hidden(value.ty);
        setup.push(Statement::Assign(slot, value));
        self.local(slot)
    }

    fn complex_pair(
        &mut self,
        expr: ast::Expr<'_>,
        setup: &mut Vec<Statement>,
    ) -> Result<Pair, String> {
        match expr.classify() {
            ast::ExprKind::Name(n)
                if let Some(&slot) = self.names.get(n.id())
                    && let Some(&pair) = self.complex_pairs.get(&slot) =>
            {
                if !self.assigned.contains(&slot) {
                    return Err(error(
                        self.source,
                        &n,
                        "local may be uninitialized on this path",
                    ));
                }
                Ok(pair.map(|s| self.local(s)))
            }
            ast::ExprKind::NumberLiteral(n)
                if let ast::Number::Complex { real, imag } = n.value() =>
            {
                Ok([math::float(real), math::float(imag)])
            }
            ast::ExprKind::Call(call)
                if self.unshadowed_builtin(call.func(), "complex")
                    && call.arguments().keywords().is_empty()
                    && call.arguments().args().len() <= 2 =>
            {
                let mut pair = [math::float(0.0), math::float(0.0)];
                for (arg, value) in call.arguments().args().iter().zip(&mut pair) {
                    let operand = self.expr(arg)?;
                    // Python evaluates the arguments before converting either one.
                    let temp = self.complex_temp(operand, setup);
                    *value = math::number(temp, Type::Float)
                        .ok_or_else(|| self.unsupported_builtin("complex argument", &arg))?;
                }
                Ok(pair)
            }
            ast::ExprKind::UnaryOp(u) if matches!(u.op(), UnaryOp::USub | UnaryOp::UAdd) => {
                let pair = self.complex_pair(u.operand(), setup)?;
                Ok(if u.op() == UnaryOp::USub {
                    pair.map(|x| Expr {
                        ty: Type::Float,
                        kind: ExprKind::Unary(u.op(), Box::new(x)),
                    })
                } else {
                    pair
                })
            }
            ast::ExprKind::BinOp(b)
                if matches!(b.op(), ast::Operator::Add | ast::Operator::Sub) =>
            {
                let left = self.complex_pair(b.left(), setup)?;
                let [x, y] = left.map(|e| self.complex_temp(e, setup));
                let [a, b2] = self.complex_pair(b.right(), setup)?;
                Ok([
                    self.binary_expr(b.op(), x, a, b)?,
                    self.binary_expr(b.op(), y, b2, b)?,
                ])
            }
            ast::ExprKind::BinOp(b)
                if b.op() == ast::Operator::Pow
                    && let ast::ExprKind::NumberLiteral(n) = b.right().classify()
                    && matches!(&n.value(), ast::Number::Int(i) if i.as_i64() == Some(2)) =>
            {
                let pair = self.complex_pair(b.left(), setup)?;
                let operands = pair.map(|e| self.complex_temp(e, setup));
                Ok([
                    math_call(ScalarMath::SquareReal, operands.clone()),
                    math_call(ScalarMath::SquareImag, operands),
                ])
            }
            _ => Err(self.unsupported_builtin("complex arithmetic", &expr)),
        }
    }

    /// An attribute read must evaluate even the component that it discards.
    pub(super) fn complex_read(
        &mut self,
        operand: ast::Expr<'_>,
        component: Option<usize>,
    ) -> Result<Expr, String> {
        let mut body = Vec::new();
        let pair = self.complex_pair(operand, &mut body)?;
        let value = if let Some(i) = component {
            let values = pair.map(|e| self.complex_temp(e, &mut body));
            values[i].clone()
        } else {
            math_call(ScalarMath::ComplexAbs, pair)
        };
        if body.is_empty() {
            return Ok(value);
        }
        // A constructor argument can bind an ordinary Python name. Its
        // lifetime extends beyond this read. Clear only our snapshots.
        let clear = body
            .iter()
            .map(|stmt| match stmt {
                Statement::Assign(slot, _) => *slot,
                _ => unreachable!("complex snapshots are direct assignments"),
            })
            .collect();
        Ok(Expr {
            ty: Type::Float,
            kind: ExprKind::Scope {
                body,
                value: Box::new(value),
                clear,
            },
        })
    }
}
