//! Machine arithmetic is chosen here, including the leaves of finite
//! dispatch and operations shared by builtins. An integer quotient is
//! rounded as an exact ratio, not as the division of two rounded inputs.
use crate::{Layout, NumberPath, Ty, Types};
use imre_analysis::Kind;
use imre_ir::Binary;

impl Types {
    pub fn integer_result(&self, ty: Ty) -> Result<Ty, String> {
        match self.get(ty) {
            Layout::Variant(arms) => arms
                .iter()
                .find(|(k, _)| *k == Kind::Int)
                .map(|v| v.1)
                .ok_or_else(|| "missing integer result arm".into()),
            _ if ty.integer() => Ok(ty),
            _ => Err("expected an integer result".into()),
        }
    }

    /// The result may be wider than either input. Conversely a bounded
    /// result does not license discarding the high bits of an operand.
    pub fn binary_path(&self, op: Binary, x: Ty, y: Ty, result: Ty) -> Result<NumberPath, String> {
        use Binary::*;
        use NumberPath::*;
        if matches!(self.get(x), Layout::Variant(_)) || matches!(self.get(y), Layout::Variant(_)) {
            return Ok(Alternatives);
        }
        if x == Ty::NONE || y == Ty::NONE {
            return Ok(TypeError);
        }
        if x == Ty::COMPLEX || y == Ty::COMPLEX {
            return if matches!(op, Add | Sub | Mul | TrueDiv | Pow)
                && [x, y].iter().all(|&t| t == Ty::COMPLEX || t.numeric())
                && self.bridge(Ty::COMPLEX, result).is_some()
            {
                Ok(Complex)
            } else {
                Err(format!("unsupported complex {op:?} operation"))
            };
        }
        if !x.numeric() || !y.numeric() {
            return Err(format!(
                "unsupported operation {:?} {op:?} {:?}",
                self.get(x),
                self.get(y)
            ));
        }
        if op == MatMul
            || (matches!(op, And | Or | Xor | Shl | Shr) && (x == Ty::FLOAT || y == Ty::FLOAT))
        {
            return Ok(TypeError);
        }
        let small = x.small() && y.small();
        let (path, produced) =
            if x == Ty::FLOAT || y == Ty::FLOAT || (op == Pow && result == Ty::FLOAT) {
                (Float, Ty::FLOAT)
            } else if op == TrueDiv {
                (if small { WordRatio } else { WideRatio }, Ty::FLOAT)
            } else if x == Ty::BOOL && y == Ty::BOOL && matches!(op, And | Or | Xor) {
                (Boolean, Ty::BOOL)
            } else {
                let target = self.integer_result(result)?;
                if small && target == Ty::WORD {
                    (Word, Ty::WORD)
                } else {
                    (Checked, Ty::INTEGER)
                }
            };
        if self.bridge(produced, result).is_none() {
            return Err(format!("invalid result layout for {op:?}"));
        }
        Ok(path)
    }
}

/// Representation and semantic facts are orthogonal. A wrapping word
/// by itself does not license a nonnegative quotient or a nonzero input.
impl NumberPath {
    pub fn refined(self, op: Binary, x: &imre_analysis::Fact, y: &imre_analysis::Fact) -> Self {
        match (self, op) {
            (Self::Word, Binary::FloorDiv | Binary::Rem)
                if x.interval.min.is_some_and(|n| n >= 0)
                    && y.interval.min.is_some_and(|n| n > 0) =>
            {
                Self::UnsignedDivision
            }
            (Self::WordRatio, Binary::TrueDiv) if x.lossless_real() && y.lossless_real() => {
                if y.interval.excludes(0) {
                    Self::NonzeroFloatDivision
                } else {
                    Self::Float
                }
            }
            (Self::Float, Binary::TrueDiv)
                if y.kind().is_some_and(Kind::integer) && y.interval.excludes(0) =>
            {
                Self::NonzeroFloatDivision
            }
            _ => self,
        }
    }
}
