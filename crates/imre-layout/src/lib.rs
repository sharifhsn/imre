//! Assign concrete storage and native actions to a verified semantic revision.
//! No parser and no backend. The only source of value and heap information
//! is the shared solve.
#![forbid(unsafe_code)]

mod descriptor;
mod numeric;
pub use descriptor::{FunctionBinding, FunctionOperand};
mod physical;
mod placement;
mod predication;
pub use predication::StoreChoice;
mod properties;
pub use properties::PropertyShape;
mod protocol;
mod reuse;
pub use placement::{Allocation, Buffer, Region};
pub use reuse::{Reuse, ReuseSite};
mod selection;
mod storage;
mod verify;

pub use physical::*;
pub use storage::*;
pub use verify::check;
