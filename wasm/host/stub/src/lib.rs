//! The ENOSYS stub for `imre:host/process`. `wac plug` composes it into an
//! Imre wasm32-wasip2 program so the program instantiates on hosts that do
//! not provide processes; every call reports `unsupported`, which the
//! runtime raises as OSError(ENOSYS), as it did before the interface existed.
//!
//! Build: cargo +ohm build --release --target wasm32-wasip2
//! (from wasm/host/stub; the result is already a component).

wit_bindgen::generate!({
    path: "../wit",
    world: "stub",
    generate_all,
});

use exports::imre::host::process::{
    ErrorCode, ExitStatus, Guest, GuestChild, SpawnOptions,
};
use wasi::io::poll::Pollable;
use wasi::io::streams::{InputStream, OutputStream};

/// Never constructed: spawn always fails.
struct Child;

impl GuestChild for Child {
    fn pid(&self) -> u32 {
        0
    }
    fn take_stdin(&self) -> Option<OutputStream> {
        None
    }
    fn take_stdout(&self) -> Option<InputStream> {
        None
    }
    fn take_stderr(&self) -> Option<InputStream> {
        None
    }
    fn subscribe(&self) -> Pollable {
        unreachable!("no child exists")
    }
    fn try_wait(&self) -> Result<Option<ExitStatus>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn wait(&self) -> Result<ExitStatus, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn kill(&self, _signal: i32) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
}

struct Stub;

impl Guest for Stub {
    type Child = Child;

    fn spawn(_options: SpawnOptions) -> Result<exports::imre::host::process::Child, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
}

export!(Stub);
