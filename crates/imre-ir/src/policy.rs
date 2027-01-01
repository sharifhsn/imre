//! An assumption is part of the language contract. Optimization level is
//! independent and must never change this contract.
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Integers {
    #[default]
    Python,
    Wrap64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Policy {
    pub integers: Integers,
}

impl Policy {
    pub const fn wrap(self) -> bool {
        matches!(self.integers, Integers::Wrap64)
    }

    /// Stable across Rust compiler versions. Bump the schema if the semantics
    /// attached to any bit change.
    pub const fn fingerprint(self) -> &'static str {
        match self.integers {
            Integers::Python => "policy:v1:int=python",
            Integers::Wrap64 => "policy:v1:int=wrap64",
        }
    }
}

impl FromStr for Policy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "int-overflow=python" => Ok(Self::default()),
            "int-overflow=wrap64" => Ok(Self {
                integers: Integers::Wrap64,
            }),
            _ => Err(format!(
                "unknown compiler policy {s:?}, expected int-overflow=python or int-overflow=wrap64"
            )),
        }
    }
}
