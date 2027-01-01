//! Whole-program, representation-independent dataflow.
#![forbid(unsafe_code)]

mod domain;

pub use domain::*;
mod interval;
pub use interval::*;
mod facts;
pub use facts::*;
mod lifetime;
mod presence;
mod safety;
pub use lifetime::Exposure;
mod solver;
pub use solver::analyze;
