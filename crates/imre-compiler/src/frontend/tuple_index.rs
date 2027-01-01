//! Exact fixed tuples can use a runtime index when every selectable field has the same representation.
use super::*;

/// Distinguish a dynamic index from an out-of-bounds integer literal.
/// A boxed tuple can always defer either case to Python's indexing rules.
pub(super) fn literal_offset(key: ast::Expr<'_>, len: usize) -> Option<Option<usize>> {
    let (operand, negative) = match key.classify() {
        ast::ExprKind::UnaryOp(op) if op.op() == ast::UnaryOp::USub => (op.operand(), true),
        _ => (key, false),
    };
    let number = operand.as_number_literal_expr()?;
    let ast::Number::Int(n) = number.value() else {
        return None;
    };
    Some(n.as_u64().and_then(|i| {
        let i = usize::try_from(i).ok()?;
        if negative && i != 0 {
            len.checked_sub(i)
        } else {
            (i < len).then_some(i)
        }
    }))
}

impl Checker<'_> {
    pub(super) fn fixed_tuple_item(
        &mut self,
        tuple: Expr,
        fields: &[Type],
        key: ast::Expr<'_>,
        at: ast::Expr<'_>,
    ) -> Result<Expr, String> {
        // A known offset keeps its direct field access, including on heterogeneous tuples.
        let literal = literal_offset(key, fields.len());
        if let Some(Some(i)) = literal {
            return Ok(Expr {
                ty: fields[i],
                kind: ExprKind::Field(Box::new(tuple), i),
            });
        }
        let element = self
            .types
            .homogeneous_tuple_element(tuple.ty)
            .ok_or_else(|| {
                error(
                    self.source,
                    &at,
                    if literal.is_some() {
                        "tuple index is out of bounds"
                    } else {
                        "a runtime tuple index requires one concrete element type"
                    },
                )
            })?;
        let key = self.expr(key)?;
        let key = match key.ty {
            Type::Int => key,
            Type::Bool => Expr {
                ty: Type::Int,
                kind: ExprKind::Builtin(Builtin::Int(None), vec![key]),
            },
            _ => {
                return Err(error(
                    self.source,
                    &at,
                    "runtime tuple indexing requires an exact int or bool index",
                ));
            }
        };
        Ok(Expr {
            ty: element,
            kind: ExprKind::Builtin(Builtin::TupleGet, vec![tuple, key]),
        })
    }
}
