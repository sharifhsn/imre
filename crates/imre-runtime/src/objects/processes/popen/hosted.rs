//! `subprocess.run`, `check_output` and `call` on wasm32-wasip2 with the
//! `host-process` feature, over the `imre:host/process` import
//! (wasm/host/wit/process.wit, wasm/PROCESS.md). imre-host provides it with
//! `--allow-process`; without that flag, or on a host given the ENOSYS stub,
//! every spawn fails and the call raises OSError (ENOSYS), as WASI builds do
//! without the feature.
//!
//! Supported: argv or shell commands, cwd, env, stdin/stdout/stderr as
//! inherit, PIPE, DEVNULL or (stderr) STDOUT, input, timeout, check, text.
//! An explicit `executable=` replaces argv[0] (the host interface runs
//! argv[0]). Descriptor and file redirects, pass_fds, process groups and
//! Popen objects raise OSError (ENOSYS).

use std::ffi::CStr;
use std::time::{Duration, Instant};

use super::communicate::Exchange;
use super::*;

mod bindings {
    wit_bindgen::generate!({
        path: "../../wasm/host/wit",
        world: "imre:host/guest",
        generate_all,
    });
}

use bindings::imre::host::process::{self, ErrorCode, ExitStatus, SpawnOptions, Stdio};
use bindings::wasi::io::streams::StreamError;

/// How long a timed wait sleeps between readiness checks.
const TICK: Duration = Duration::from_millis(2);
const READ_SIZE: u64 = 64 * 1024;
const WRITE_SIZE: usize = 4096;

fn unsupported() -> Error {
    errno_error(io::Error::from_raw_os_error(libc::ENOSYS))
}

fn host_error(code: ErrorCode, program: &str) -> Error {
    let errno = match code {
        ErrorCode::Unsupported => return unsupported(),
        ErrorCode::NotFound => libc::ENOENT,
        ErrorCode::PermissionDenied => libc::EACCES,
        ErrorCode::Invalid => libc::EINVAL,
        ErrorCode::NoSuchProcess => libc::ESRCH,
        ErrorCode::Other => libc::EIO,
    };
    let name = matches!(code, ErrorCode::NotFound | ErrorCode::PermissionDenied)
        .then(|| crate::objects::exceptions::Filename::Str(StrOwner::new(Str::from(program))));
    crate::objects::files::errno_with_filenames(io::Error::from_raw_os_error(errno), name, None)
}

fn text(value: &CStr) -> String {
    String::from_utf8_lossy(value.to_bytes()).into_owned()
}

fn returncode(status: ExitStatus) -> i32 {
    match status {
        ExitStatus::Exited(code) => code,
        ExitStatus::Signaled(signal) => -signal,
    }
}

/// Wait until any pollable is ready, or the deadline passes (returns false).
fn ready(pollables: &[&bindings::wasi::io::poll::Pollable], deadline: Option<Instant>) -> bool {
    let Some(deadline) = deadline else {
        bindings::wasi::io::poll::poll(pollables);
        return true;
    };
    loop {
        if pollables.iter().any(|p| p.ready()) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(TICK.min(deadline - now));
    }
}

/// Run the configured command to completion and return its original argv,
/// the exchange and (once reaped) its return code.
///
/// # Safety
/// The launch configuration and its owners stay rooted throughout.
pub(super) unsafe fn run(
    config: &LaunchConfig,
    input: &[u8],
    timeout: Option<&super::super::Deadline>,
) -> Result<(OwnedWord, Exchange, Option<i32>)> {
    cleanup();
    // SAFETY: the settings describe the rooted command.
    let args = unsafe { WordKind::new(config.arg_kind).acquire(config.args as Word) };
    let modes = [12, 0, 4].map(|shift| (config.streams >> shift) & 15);
    if modes[1] == 5 {
        return Err(Error::new(
            Kind::ValueError,
            "STDOUT can only be used for stderr",
        ));
    }
    if config.streams & (1 << 22) != 0 {
        return Err(ambiguous_text_mode());
    }
    let stdio = |mode| match mode {
        0 => Ok(Stdio::Inherit),
        1 => Ok(Stdio::Pipe),
        2 => Ok(Stdio::Null),
        5 => Ok(Stdio::Stdout),
        _ => Err(unsupported()),
    };
    let (stdin, stdout, stderr) = (stdio(modes[0])?, stdio(modes[1])?, stdio(modes[2])?);
    // The same conversions as prepare_command, without its native launch
    // state (which probes the fd table, absent on WASI).
    // SAFETY: the caller roots the command, directory and environment.
    let (mut argv, executable, cwd, env) = unsafe {
        let env = if config.env.is_null() {
            None
        } else {
            Some(object(config.env).0.with(|storage| {
                let Storage::Dictionary(mapping) = storage else {
                    fail("SystemError", "expected an environment dictionary");
                };
                mapping.string_pairs()
            })?)
        };
        if env
            .as_ref()
            .is_some_and(|pairs| pairs.iter().any(|(key, _)| key.contains('=')))
        {
            return Err(Error::new(
                Kind::ValueError,
                "illegal environment variable name",
            ));
        }
        let executable = super::super::argv::optional_path(config.executable, config.executable_kind)?;
        let argv = super::super::argv::copy(&args)?;
        let cwd = super::super::argv::optional_path(config.cwd, config.cwd_kind)?;
        (argv, executable, cwd, env)
    };
    if config.shell {
        let shell = executable
            .as_deref()
            .filter(|p| !p.to_bytes().is_empty())
            .unwrap_or(super::super::DEFAULT_SHELL);
        argv.splice(..0, [shell.to_owned(), c"-c".to_owned()]);
    } else if let Some(executable) = executable
        && let Some(first) = argv.first_mut()
    {
        *first = executable;
    }
    let argv: Vec<String> = argv.iter().map(|s| text(s)).collect();
    if argv.is_empty() {
        return Err(Error::new(Kind::IndexError, "list index out of range"));
    }
    let env = env.map(|pairs| {
        pairs
            .iter()
            .map(|(key, value)| {
                (
                    String::from_utf8_lossy(key.as_bytes()).into_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect()
    });
    let options = SpawnOptions {
        argv: argv.clone(),
        env,
        cwd: cwd.as_deref().map(text),
        stdin,
        stdout,
        stderr,
    };
    let deadline = timeout
        .map(|t| t.seconds())
        .transpose()?
        .map(|seconds| Instant::now() + Duration::from_secs_f64(seconds.max(0.0)));
    let child = process::spawn(&options).map_err(|code| host_error(code, &argv[0]))?;

    if let Some(pipe) = child.take_stdin() {
        // A child that exits without reading closes the pipe: CPython ignores
        // that BrokenPipeError, so stop writing quietly.
        for chunk in input.chunks(WRITE_SIZE) {
            if pipe.blocking_write_and_flush(chunk).is_err() {
                break;
            }
        }
    }

    let mut readers = [child.take_stdout(), child.take_stderr()];
    let captured = [readers[0].is_some(), readers[1].is_some()];
    let mut output = [Vec::new(), Vec::new()];
    let mut timed_out = false;
    while readers.iter().any(Option::is_some) {
        let open: Vec<usize> = (0..2).filter(|&i| readers[i].is_some()).collect();
        let pollables: Vec<_> = open
            .iter()
            .map(|&i| readers[i].as_ref().expect("open reader").subscribe())
            .collect();
        let refs: Vec<_> = pollables.iter().collect();
        if !ready(&refs, deadline) {
            timed_out = true;
            break;
        }
        drop(refs);
        // Each pollable borrows its stream: drop them before any stream closes.
        drop(pollables);
        for i in open {
            let reader = readers[i].as_ref().expect("open reader");
            match reader.read(READ_SIZE) {
                Ok(bytes) => output[i].extend_from_slice(&bytes),
                Err(StreamError::Closed) => readers[i] = None,
                Err(StreamError::LastOperationFailed(error)) => {
                    let message = error.to_debug_string();
                    readers[i] = None;
                    return Err(Error::new(Kind::OSError, message));
                }
            }
        }
    }
    drop(readers);

    let status = if timed_out {
        None
    } else {
        let exit = child.subscribe();
        let exited = ready(&[&exit], deadline);
        drop(exit);
        if exited {
            Some(child.wait().map_err(|code| host_error(code, &argv[0]))?)
        } else {
            None
        }
    };
    let Some(status) = status else {
        // TimeoutExpired: kill, reap, and report what was read so far.
        let _ = child.kill(libc::SIGKILL);
        let _ = child.wait();
        let mut snapshot = |i: usize| captured[i].then(|| std::mem::take(&mut output[i]));
        let streams = [snapshot(0), snapshot(1)];
        return Ok((args, Exchange::Timeout(streams, None), None));
    };
    let code = returncode(status);
    Ok((args, Exchange::Done(output), Some(code)))
}
