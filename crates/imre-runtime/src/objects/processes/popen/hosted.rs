//! Child processes on wasm32-wasip2 with the `host-process` feature, over the
//! `imre:host/process` import (wasm/host/wit/process.wit, wasm/PROCESS.md).
//! imre-host provides it with `--allow-process`; without that flag, or on a
//! host given the ENOSYS stub, every spawn raises OSError (ENOSYS), as WASI
//! builds do without the feature.
//!
//! The host's pipes become ordinary file descriptors: each wasi:io stream is
//! registered in wasi-libc's descriptor table with a small vtable, so libc's
//! read, write, poll and close work on it. Popen's file objects,
//! communicate() and the run/call wrappers then use the native code
//! unchanged; only launching and the child's status go through the host.
//!
//! Supported: argv or shell commands, executable, cwd, env, and each stream
//! as inherit, PIPE, DEVNULL, STDOUT (stderr), or the same standard
//! descriptor (stdin=0, stdout=1, stderr=2). Other descriptor and file
//! redirects, preexec_fn, process groups, sessions and umask raise OSError
//! (ENOSYS); pass_fds and close_fds have nothing to pass. argv and cwd are
//! host paths; an explicit `executable=` replaces argv[0], since the host
//! runs argv[0].

use std::ffi::{CStr, c_void};
use std::os::fd::{FromRawFd, RawFd};

use super::control::ChildControl;
use super::*;

mod bindings {
    wit_bindgen::generate!({
        path: "../../wasm/host/wit",
        world: "imre:host/guest",
        generate_all,
    });
}

pub(super) use bindings::imre::host::process::ErrorCode as HostError;
use bindings::imre::host::process::{self, ErrorCode, ExitStatus, SpawnOptions, Stdio};
use bindings::wasi::io::poll::Pollable;
use bindings::wasi::io::streams::{InputStream, OutputStream};

pub(in crate::objects::processes) use bindings::imre::host::process::Child;

// ---------------------------------------------------------------------------
// wasi-libc descriptors over wasi:io streams. The layouts mirror
// libc-bottom-half/headers/private/wasi/descriptor_table.h at wasi-sdk-34
// (wasm32-wasip2): every field is 32 bits except off_t and durations.

#[repr(C)]
struct Entry {
    data: *mut Pipe,
    vtable: *const Vtable,
}

/// `wasi_read_t` and `wasi_write_t` share this layout on wasip2.
#[repr(C)]
struct StreamRequest {
    offset: *mut i64,
    blocking: bool,
    timeout: u64,
    stream: u32,
    pollable: *mut u32,
}

type Callback = usize;

/// `descriptor_vtable_t`: the generic and file operations, then sockets and
/// poll hooks, which stay NULL.
#[repr(C)]
struct Vtable {
    free: unsafe extern "C" fn(*mut Pipe),
    get_read_stream: unsafe extern "C" fn(*mut Pipe, *mut StreamRequest) -> i32,
    get_write_stream: unsafe extern "C" fn(*mut Pipe, *mut StreamRequest) -> i32,
    set_blocking: unsafe extern "C" fn(*mut Pipe, bool) -> i32,
    fstat: unsafe extern "C" fn(*mut Pipe, *mut libc::stat) -> i32,
    get_file: Callback,
    seek: Callback,
    fcntl_getfl: unsafe extern "C" fn(*mut Pipe) -> i32,
    fcntl_setfl: unsafe extern "C" fn(*mut Pipe, i32) -> i32,
    isatty: Callback,
    sockets: [Callback; 11],
    poll_register: Callback,
    poll_finish: Callback,
}

// SAFETY: the table holds only function pointers and NULLs.
unsafe impl Sync for Vtable {}

/// The descriptor's data. libc requires the reference count first.
#[repr(C)]
struct Pipe {
    refcnt: u32,
    /// Own handles; zero when absent.
    input: u32,
    output: u32,
    /// Lazily created by libc through the request's pointer.
    pollable: u32,
    nonblocking: bool,
}

unsafe extern "C" {
    fn descriptor_table_insert(entry: Entry) -> i32;
}

fn set_errno(code: i32) -> i32 {
    errno::set_errno(errno::Errno(code));
    -1
}

unsafe extern "C" fn pipe_free(pipe: *mut Pipe) {
    // SAFETY: libc frees each entry once, after its last reference.
    let pipe = unsafe { Box::from_raw(pipe) };
    // The pollable is a child of its stream: drop it first.
    // SAFETY: each nonzero handle is owned by this descriptor alone.
    unsafe {
        if pipe.pollable != 0 {
            drop(Pollable::from_handle(pipe.pollable));
        }
        if pipe.input != 0 {
            drop(InputStream::from_handle(pipe.input));
        }
        if pipe.output != 0 {
            drop(OutputStream::from_handle(pipe.output));
        }
    }
}

unsafe fn request(pipe: *mut Pipe, request: *mut StreamRequest, stream: u32) -> i32 {
    if stream == 0 {
        return set_errno(libc::EBADF);
    }
    // SAFETY: libc passes live descriptor data and a writable request.
    unsafe {
        let request = &mut *request;
        request.offset = std::ptr::null_mut();
        request.blocking = !(*pipe).nonblocking;
        request.timeout = 0;
        request.stream = stream;
        request.pollable = &raw mut (*pipe).pollable;
    }
    0
}

unsafe extern "C" fn pipe_read_stream(pipe: *mut Pipe, read: *mut StreamRequest) -> i32 {
    // SAFETY: as for request.
    unsafe { request(pipe, read, (*pipe).input) }
}

unsafe extern "C" fn pipe_write_stream(pipe: *mut Pipe, write: *mut StreamRequest) -> i32 {
    // SAFETY: as for request.
    unsafe { request(pipe, write, (*pipe).output) }
}

unsafe extern "C" fn pipe_set_blocking(pipe: *mut Pipe, blocking: bool) -> i32 {
    // SAFETY: libc passes live descriptor data.
    unsafe { (*pipe).nonblocking = !blocking };
    0
}

unsafe extern "C" fn pipe_fstat(_: *mut Pipe, stat: *mut libc::stat) -> i32 {
    // SAFETY: libc passes a writable stat buffer.
    unsafe {
        std::ptr::write_bytes(stat, 0, 1);
        (*stat).st_mode = libc::S_IFIFO | 0o600;
    }
    0
}

unsafe extern "C" fn pipe_getfl(pipe: *mut Pipe) -> i32 {
    // SAFETY: libc passes live descriptor data.
    let pipe = unsafe { &*pipe };
    let access = if pipe.input != 0 {
        libc::O_RDONLY
    } else {
        libc::O_WRONLY
    };
    access
        | if pipe.nonblocking {
            libc::O_NONBLOCK
        } else {
            0
        }
}

unsafe extern "C" fn pipe_setfl(pipe: *mut Pipe, flags: i32) -> i32 {
    // SAFETY: libc passes live descriptor data.
    unsafe { (*pipe).nonblocking = flags & libc::O_NONBLOCK != 0 };
    0
}

static PIPE_VTABLE: Vtable = Vtable {
    free: pipe_free,
    get_read_stream: pipe_read_stream,
    get_write_stream: pipe_write_stream,
    set_blocking: pipe_set_blocking,
    fstat: pipe_fstat,
    get_file: 0,
    seek: 0,
    fcntl_getfl: pipe_getfl,
    fcntl_setfl: pipe_setfl,
    isatty: 0,
    sockets: [0; 11],
    poll_register: 0,
    poll_finish: 0,
};

/// Register a host stream as a new descriptor that owns it.
fn descriptor(input: Option<InputStream>, output: Option<OutputStream>) -> io::Result<RawFd> {
    let pipe = Box::into_raw(Box::new(Pipe {
        refcnt: 0,
        input: input.map_or(0, |stream| stream.take_handle()),
        output: output.map_or(0, |stream| stream.take_handle()),
        pollable: 0,
        nonblocking: false,
    }));
    // SAFETY: a fresh entry with a zero count; on failure libc runs pipe_free.
    let fd = unsafe {
        descriptor_table_insert(Entry {
            data: pipe,
            vtable: &PIPE_VTABLE,
        })
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(fd)
    }
}

// ---------------------------------------------------------------------------
// Launch and child status.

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

pub(super) fn status_error(code: ErrorCode) -> Error {
    host_error(code, "")
}

pub(super) fn returncode(status: ExitStatus) -> i32 {
    match status {
        ExitStatus::Exited(code) => code,
        ExitStatus::Signaled(signal) => -signal,
    }
}

fn text(value: &CStr) -> String {
    String::from_utf8_lossy(value.to_bytes()).into_owned()
}

/// Launch through the host. Mirrors the native spawn's validation order for
/// the arguments it supports.
///
/// # Safety
/// The launch configuration and its owners stay rooted throughout.
pub(super) unsafe fn spawn(config: &LaunchConfig, extras: LaunchExtras<'_, '_>) -> Result<Popen> {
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
    if extras.fork_exec.is_some() || extras.prepared.is_some() || extras.boxed_child.is_some() {
        return Err(unsupported());
    }
    if let Some((group, mask, new_session)) = extras.child {
        // SAFETY: the launch trailer roots the mask and any group integer.
        let default_group = group == 0 || unsafe { Int::borrow(group) }.as_small() == Some(-1);
        // SAFETY: as above.
        let mask = unsafe { Int::borrow(mask) };
        if new_session || !default_group || mask.big().sign() != num_bigint::Sign::Minus {
            return Err(unsupported());
        }
    }
    let mut stdio = [Stdio::Inherit; 3];
    for (index, mode) in modes.into_iter().enumerate() {
        stdio[index] = match mode {
            0 => Stdio::Inherit,
            1 => Stdio::Pipe,
            2 => Stdio::Null,
            5 => Stdio::Stdout,
            6 => {
                // SAFETY: mode 6 denotes the caller's rooted integer descriptor.
                let fd = unsafe { Int::borrow(extras.redirects[index]) };
                if fd.as_small() == Some(index as i64) {
                    Stdio::Inherit
                } else {
                    return Err(unsupported());
                }
            }
            _ => return Err(unsupported()),
        };
    }
    let bufsize = if modes.contains(&1) {
        // SAFETY: the caller roots the buffer-size integer.
        let size = unsafe { Int::borrow(config.bufsize) };
        match size.as_small().and_then(|n| i32::try_from(n).ok()) {
            Some(size) => size,
            None => return Err(c_int_overflow()),
        }
    } else {
        -1
    };

    // The conversions of prepare_command, without its native launch state
    // (which probes the descriptor table for fork/exec).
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
        let executable =
            super::super::argv::optional_path(config.executable, config.executable_kind)?;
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
    if argv.is_empty() {
        return Err(Error::new(Kind::IndexError, "list index out of range"));
    }
    let argv: Vec<String> = argv.iter().map(|s| text(s)).collect();
    let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let env = match extras.environment {
        Some(pairs) => Some(pairs.iter().map(|(k, v)| (lossy(k), lossy(v))).collect()),
        None => env.map(|pairs| {
            pairs
                .iter()
                .map(|(key, value)| (lossy(key.as_bytes()), lossy(value.as_bytes())))
                .collect()
        }),
    };
    let options = SpawnOptions {
        argv,
        env,
        cwd: cwd.as_deref().map(text),
        stdin: stdio[0],
        stdout: stdio[1],
        stderr: stdio[2],
    };
    let child = process::spawn(&options).map_err(|code| host_error(code, &options.argv[0]))?;

    let text = config.streams & (1 << 16) != 0;
    let mut pipes: Pipes = Default::default();
    let ends = [
        child.take_stdin().map(|w| descriptor(None, Some(w))),
        child.take_stdout().map(|r| descriptor(Some(r), None)),
        child.take_stderr().map(|r| descriptor(Some(r), None)),
    ];
    for (index, end) in ends.into_iter().enumerate() {
        if let Some(fd) = end {
            let fd = fd.map_err(errno_error)?;
            // SAFETY: descriptor returned a fresh descriptor that this file now owns.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            pipes[index] = Some(FileState::pipe(file, index != 0, text, bufsize)?);
        }
    }
    Ok(Popen {
        pipes,
        args,
        control: Arc::new(ChildControl::new(LaunchedChild::Hosted(child))),
        communication: Default::default(),
        drop_action: DropAction::Finalize,
        poll_override: None,
    })
}

/// Block until the child exits, without consuming its status.
pub(super) fn exit_pollable(child: &Child) -> Pollable {
    child.subscribe()
}
