//! `libc` for imre-runtime.
//!
//! Native targets get the `libc` crate unchanged. On WASI (`wasm32-wasip1`)
//! this also provides the socket, process, signal and credential items that
//! wasi-libc lacks, with Linux values and `repr(C)` layouts so the runtime
//! compiles unchanged. Every such function fails with `ENOSYS` (or returns a
//! documented constant), so Python code sees `OSError` instead of a link error.
#![no_std]
#![allow(non_camel_case_types, clippy::missing_safety_doc)]

pub use libc::*;

#[cfg(target_os = "wasi")]
mod wasi;
#[cfg(target_os = "wasi")]
pub use wasi::*;
#[cfg(target_os = "wasi")]
mod wasi_layout;
#[cfg(target_os = "wasi")]
pub use wasi_layout::{
    asctime_r, fstat, fstatat, gmtime_r, localtime_r, lstat, mktime, stat, strftime, timegm, tm,
};
