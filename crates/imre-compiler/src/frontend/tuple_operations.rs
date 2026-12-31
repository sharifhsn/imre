//! Python tuple operations evaluate both operands in source order. A tuple
//! result shares references to the original elements, including mutable ones.

use super::*;

impl Checker<'_> {
    pub(super) fn tuple_operation(
        &self,
        op: ast::Operator,
        left: &Expr,
        right: &Expr,
    ) -> Option<Expr> {
        if op == ast::Operator::Add {
            let mut parts = self.types.tuple_parts(left.ty)?;
            parts.extend(self.types.tuple_parts(right.ty)?);
            let ty = if parts.iter().any(|part| part.1) {
                self.types.display_tuple(parts)
            } else {
                self.types
                    .tuple(parts.into_iter().map(|part| part.0).collect())
            };
            return Some(Expr {
                ty,
                kind: ExprKind::Builtin(Builtin::TupleConcat, vec![left.clone(), right.clone()]),
            });
        }
        let (tuple, count) = if matches!(left.ty, Type::Int | Type::Bool) {
            (right, left)
        } else if matches!(right.ty, Type::Int | Type::Bool) {
            (left, right)
        } else {
            return None;
        };
        let mut parts = self.types.tuple_parts(tuple.ty)?;
        // Use the same static shape budget as itertools.product. Larger
        // results are still constructed with their full Python lengths.
        let copies = match &count.kind {
            ExprKind::Int(s) => s.parse::<usize>().ok(),
            ExprKind::Bool(b) => Some(usize::from(*b)),
            _ => None,
        };
        let ty = if parts.is_empty() || copies == Some(0) {
            self.types.tuple(Vec::new())
        } else if copies == Some(1) {
            tuple.ty
        } else if let Some(n) = copies
            && parts.iter().all(|part| !part.1)
            && parts.len().checked_mul(n).is_some_and(|len| len <= 256)
        {
            let fields = parts.into_iter().map(|part| part.0).collect::<Vec<_>>();
            self.types.tuple(fields.repeat(n))
        } else {
            // A dynamic repetition does not guarantee a fixed prefix. For
            // heterogeneous inputs, only a type common to all candidates
            // can be projected without an additional runtime check.
            for (_, repeated) in &mut parts {
                *repeated = true;
            }
            self.types.display_tuple(parts)
        };
        Some(Expr {
            ty,
            kind: ExprKind::Builtin(
                Builtin::TupleRepeat,
                vec![
                    powers::integer(left.clone()),
                    powers::integer(right.clone()),
                ],
            ),
        })
    }
}
