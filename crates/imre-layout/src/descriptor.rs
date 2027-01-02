//! A descriptor changes the logical target, often without changing the
//! payload. Validate the payload once, including every alternative of a
//! mutable class slot. Code generation consumes this same projection.

use crate::{Layout, Ty, Types};
use imre_analysis::{FunctionView, Kind, Place};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionOperand {
    Value,
    Erased,
    /// An ordinary method without a closure.
    Instance,
    /// Instance and function environment.
    Pair,
    /// Projections out of an existing pair.
    Receiver,
    Environment,
}

#[derive(Clone, Copy, Debug)]
pub struct FunctionBinding {
    pub ty: Ty,
    pub operand: FunctionOperand,
}

impl FunctionBinding {
    fn same(ty: Ty) -> Self {
        Self {
            ty,
            operand: FunctionOperand::Value,
        }
    }
}

impl Types {
    pub fn member_binding(
        &self,
        slot: Place,
        receiver: Ty,
        part: Ty,
        dst: Ty,
    ) -> Result<FunctionBinding, String> {
        if matches!(slot, Place::Field(..)) {
            return Ok(FunctionBinding::same(part));
        }
        let (owner, instance) = match self.get(receiver) {
            Layout::Record(c) | Layout::Nullable(c) => (*c, true),
            Layout::Target(Kind::Class(c), _) => (*c, false),
            _ => return Err("member lookup requires a class or instance".into()),
        };
        self.binding(FunctionView::Access { owner, instance }, part, dst)
    }

    pub fn binding(
        &self,
        view: FunctionView,
        part: Ty,
        dst: Ty,
    ) -> Result<FunctionBinding, String> {
        use FunctionOperand as Input;
        let &Layout::Target(source, payload) = self.get(part) else {
            return Ok(FunctionBinding::same(part));
        };
        let result = view.apply(source);
        if source == result {
            return Ok(FunctionBinding::same(part));
        }
        let ty = match self.get(dst) {
            Layout::Variant(arms) => arms
                .iter()
                .find_map(|&(k, t)| (k == result).then_some(t))
                .ok_or("missing descriptor alternative")?,
            _ => dst,
        };
        let invalid = || String::from("incompatible descriptor payload");
        let operand = if let Kind::Record(c) = result {
            if self.get(ty) != &Layout::Record(c) || self.receiver(part) != ty {
                return Err(invalid());
            }
            if matches!(self.get(payload), Layout::Bound { .. }) {
                Input::Receiver
            } else {
                Input::Value
            }
        } else {
            let &Layout::Target(target, out) = self.get(ty) else {
                return Err(invalid());
            };
            if result != target {
                return Err(invalid());
            }
            match (source, target) {
                (Kind::Function(_), Kind::Method(_, c)) => {
                    let receiver = self.receiver(ty);
                    if self.get(receiver) != &Layout::Record(c) {
                        return Err(invalid());
                    }
                    match self.get(out) {
                        Layout::Bound { env, .. } if *env == payload => Input::Pair,
                        Layout::Record(_) if payload == Ty::ERASED => Input::Instance,
                        _ => return Err(invalid()),
                    }
                }
                (Kind::Method(..), Kind::Function(_)) => match self.get(payload) {
                    Layout::Bound { env, .. } if *env == out => Input::Environment,
                    Layout::Record(_) if out == Ty::ERASED => Input::Erased,
                    _ => return Err(invalid()),
                },
                (Kind::BoundClass(..), Kind::Class(_)) if out == Ty::ERASED => Input::Erased,
                _ if payload == out => Input::Value,
                _ => return Err(invalid()),
            }
        };
        Ok(FunctionBinding { ty, operand })
    }
}
