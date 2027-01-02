//! Serialize verified physical actions into sequenced Clang input.
//! Clang supplies target ABI lowering and LLVM optimization.
#![forbid(unsafe_code)]

mod emit;

pub use emit::{Translation, function_map, generate, generate_mapped};
