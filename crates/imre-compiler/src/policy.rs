//! Semantic choices shared by checking, IR rewrites, lowering and object caches.
//!
//! Keep eligibility proofs independent of permission to change program results.
//! Every non-default policy must be part of the serialized cache key.

use crate::ir::{Binary, Type, WrappingOp};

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
            _ => op,
        }
    }
}
