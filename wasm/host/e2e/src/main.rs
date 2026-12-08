//! End-to-end check of imre:host/process: run under
//!   imre-host --allow-process e2e.wasm     (real processes)
//!   imre-host e2e.wasm                     (processes disabled)
//! and compare with wasm/host/e2e/expected-{allowed,denied}.txt.
//! Build: cargo +ohm build --release --target wasm32-wasip2

wit_bindgen::generate!({
    path: "../wit",
    world: "e2e",
    generate_all,
});

use imre::host::process::{spawn, Child, ErrorCode, ExitStatus, SpawnOptions, Stdio};
use wasi::io::streams::StreamError;

fn options(argv: &[&str], stdin: Stdio, stdout: Stdio, stderr: Stdio) -> SpawnOptions {
    SpawnOptions {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        env: None,
        cwd: None,
        stdin,
        stdout,
        stderr,
    }
}

fn read_all(child: &Child, stderr: bool) -> String {
    let stream = if stderr { child.take_stderr() } else { child.take_stdout() };
    let Some(stream) = stream else { return "<no pipe>".into() };
    let mut out = Vec::new();
    loop {
        match stream.blocking_read(4096) {
            Ok(chunk) => out.extend(chunk),
            Err(StreamError::Closed) => break,
            Err(StreamError::LastOperationFailed(e)) => {
                return format!("<read failed: {}>", e.to_debug_string());
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn status(s: ExitStatus) -> String {
    match s {
        ExitStatus::Exited(code) => format!("exited {code}"),
        ExitStatus::Signaled(signal) => format!("signaled {signal}"),
    }
}

fn main() {
    // 1. echo with captured stdout.
    match spawn(&options(&["echo", "hello from a child"], Stdio::Null, Stdio::Pipe, Stdio::Inherit)) {
        Err(ErrorCode::Unsupported) => {
            println!("spawn: unsupported");
            return;
        }
        Err(code) => {
            println!("spawn failed: {code:?}");
            return;
        }
        Ok(child) => {
            print!("stdout: {}", read_all(&child, false));
            println!("{}", status(child.wait().unwrap()));
        }
    }

    // 2. stdin pipe, separate stderr, nonzero exit.
    let child = spawn(&options(
        &["sh", "-c", "cat; echo to-stderr >&2; exit 3"],
        Stdio::Pipe,
        Stdio::Pipe,
        Stdio::Pipe,
    ))
    .unwrap();
    {
        let stdin = child.take_stdin().unwrap();
        stdin.blocking_write_and_flush(b"piped data\n").unwrap();
        // Dropping the stream closes the child's stdin.
    }
    print!("cat: {}", read_all(&child, false));
    print!("stderr: {}", read_all(&child, true));
    println!("{}", status(child.wait().unwrap()));

    // 3. stderr merged into stdout.
    let child = spawn(&options(
        &["sh", "-c", "echo out; echo err >&2"],
        Stdio::Null,
        Stdio::Pipe,
        Stdio::Stdout,
    ))
    .unwrap();
    print!("merged: {}", read_all(&child, false).replace('\n', " "));
    println!();
    println!("{}", status(child.wait().unwrap()));

    // 4. kill a sleeping child; the exit pollable becomes ready.
    let child = spawn(&options(&["sleep", "30"], Stdio::Null, Stdio::Null, Stdio::Null)).unwrap();
    println!("running: {}", child.try_wait().unwrap().is_none());
    child.kill(9).unwrap();
    child.subscribe().block();
    println!("{}", status(child.try_wait().unwrap().unwrap()));
    println!("kill after exit: {}", child.kill(9).err().map_or("ok", |code| code.name()));

    // 5. a missing program.
    match spawn(&options(&["imre-no-such-program"], Stdio::Null, Stdio::Null, Stdio::Null)) {
        Err(code) => println!("missing: {}", code.name()),
        Ok(_) => println!("missing: spawned?"),
    }
}
