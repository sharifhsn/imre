//! Whole-program, representation-independent dataflow.
#![forbid(unsafe_code)]

mod calls;
mod domain;
pub use calls::*;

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
