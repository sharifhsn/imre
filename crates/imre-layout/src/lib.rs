//! Assign concrete storage and native actions to a verified semantic revision.
//! No parser and no backend. The only source of value and heap information
//! is the shared solve.
#![forbid(unsafe_code)]

mod numeric;
mod physical;
mod placement;
mod predication;
pub use predication::StoreChoice;
mod protocol;
pub use placement::{Allocation, Buffer, Region};
mod selection;
mod storage;
mod verify;

pub use physical::*;
pub use storage::*;
pub use verify::check;
