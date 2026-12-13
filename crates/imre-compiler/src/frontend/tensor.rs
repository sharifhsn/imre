//! Calls into the `_imre_tensor` provider: dense float32 matrices whose
//! kernels live in the runtime (`imre-runtime/src/objects/tensor.rs`).
//! The stub (`analysis/_imre_tensor.pyi`) makes every parameter positional.

use super::*;

use crate::ir::TensorOp;

impl Checker<'_> {
    pub(super) fn tensor_call(
        &mut self,
        call: &ast::ExprCall,
        binding: Option<Binding>,
    ) -> Result<Option<Expr>, String> {
        let Some(Binding::Intrinsic(Intrinsic::Tensor(op))) = binding else {
            return Ok(None);
        };
        self.reject_builtin_keywords(call)?;
        let (params, returns): (&[Type], Type) = match op {
            TensorOp::Zeros => (&[Type::Int, Type::Int], Type::Tensor),
            TensorOp::FromBytes => (&[Type::Bytes, Type::Int, Type::Int], Type::Tensor),
            TensorOp::Get => (&[Type::Tensor, Type::Int, Type::Int], Type::Float),
            TensorOp::Set => (
                &[Type::Tensor, Type::Int, Type::Int, Type::Float],
                Type::None,
            ),
            TensorOp::Rows | TensorOp::Cols => (&[Type::Tensor], Type::Int),
            TensorOp::Matmul | TensorOp::Add => (&[Type::Tensor, Type::Tensor], Type::Tensor),
            TensorOp::Relu => (&[Type::Tensor], Type::Tensor),
            TensorOp::ArgmaxRow => (&[Type::Tensor, Type::Int], Type::Int),
            TensorOp::FromU8 => (&[Type::Bytes, Type::Int, Type::Int], Type::Tensor),
            TensorOp::Reshape => (&[Type::Tensor, Type::Int, Type::Int], Type::Tensor),
            TensorOp::DivScalar => (&[Type::Tensor, Type::Float], Type::Tensor),
            TensorOp::Linear => (&[Type::Tensor, Type::Tensor, Type::Tensor], Type::Tensor),
            TensorOp::SoftmaxRows => (&[Type::Tensor], Type::Tensor),
            TensorOp::ArgmaxRows => (&[Type::Tensor], Type::Tensor),
            TensorOp::MaxRows => (&[Type::Tensor], Type::Tensor),
            TensorOp::Eq => (&[Type::Tensor, Type::Tensor], Type::Tensor),
            TensorOp::Sum => (&[Type::Tensor], Type::Float),
            TensorOp::SliceCols => (&[Type::Tensor, Type::Int, Type::Int], Type::Tensor),
        };
        let args = call.arguments.args.as_ref();
        if args.len() != params.len() {
            return Err(error(
                self.source,
                call,
                &format!(
                    "_imre_tensor call takes {} positional arguments, got {}",
                    params.len(),
                    args.len()
                ),
            )
            .into());
        }
        let values = args
            .iter()
            .zip(params)
            .map(|(arg, &ty)| self.expr_expected(arg, ty))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(Expr {
            ty: returns,
            kind: ExprKind::Builtin(Builtin::Tensor(op), values),
        }))
    }
}
