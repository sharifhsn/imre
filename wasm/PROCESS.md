# Subprocesses on WASI: `imre:host/process`

Item 5 of the WASI port. WASI has no processes, so `subprocess` raises
`OSError(ENOSYS)` today on every wasm target. This adds a host interface
that a willing host provides, and a stub for hosts that do not.

Interface: [`host/wit/process.wit`](host/wit/process.wit). It provides
`spawn(options) -> child`, plus `pid`, `take-stdin`/`take-stdout`/
`take-stderr` (wasi:io streams), `subscribe` (a wasi:io pollable that is
ready on exit), `try-wait`, `wait` and `kill`. Errors are errno-like codes
that the guest maps onto OSError subclasses (`unsupported` becomes ENOSYS).

## Why a component interface

Pipes are `wasi:io` streams, so a child's stdout can be polled with the
program's sockets in one `wasi:io/poll.poll` call, which is how
`communicate()` and asyncio subprocesses need to wait. That only exists
for WASI 0.2 components (wasm32-wasip2). wasm32-wasip1 and
wasm32-wasip1-threads keep raising ENOSYS.

## Host side (wasm/host)

imre-host runs core modules today, for wasip1 threads. Item 5 adds a
component path:

- If the input is a component, use `wasmtime::component::Linker` with
  `wasmtime_wasi::p2::add_to_linker_sync`, plus
  `bindgen!({ path: "wit", world: "imre:host/host", with: { "wasi:io":
  wasmtime_wasi::p2::bindings::io } })`. This way `input-stream`,
  `output-stream` and `pollable` are wasmtime-wasi's own resources.
- `spawn` uses `tokio::process::Command` inside `wasmtime_wasi::runtime::in_tokio`:
  - argv, env and cwd map directly; cwd is a host path, deliberately
    outside the preopen sandbox, because the host chose to grant processes;
  - `stdio::pipe` becomes `AsyncReadStream::new(child_stdout)` or
    `AsyncWriteStream::new(budget, child_stdin)`, pushed into the
    `ResourceTable`;
  - `stdio::stdout` for stderr is `Stdio::from(stdout_fd)` via a pipe
    created by the host with `os_pipe` before spawning.
- `subscribe` puts a `Pollable` resource in the table. Its `ready()` awaits
  the tokio child's `wait()` and stores the status for later
  `try-wait`/`wait` calls.
- `kill` sends `libc::kill(pid, sig)`, and only while the status is
  unreaped (ESRCH after).
- Access control: processes are off unless the host is started with
  `--allow-process`. Without it, `spawn` returns `unsupported`, like the stub.

## Guest side (imre-runtime, wasm32-wasip2)

- `wit-bindgen` generates the import in the runtime, for
  `cfg(all(target_os = "wasi", target_env = "p2"))` only.
- `subprocess.run`/`Popen`/`check_output`/`call` in the native runtime
  (`objects/processes.rs`) get a wasip2 backend over that import:
  - spawn, then take each pipe;
  - `communicate()`: write stdin and read stdout/stderr by polling all three
    pollables with `wasi:io/poll.poll`, then `wait`;
  - `Popen.wait(timeout)` polls the exit pollable with a
    `monotonic-clock.subscribe-duration` pollable;
  - `returncode` is `exited(c)` → c and `signaled(s)` → -s.
- The interpreter lock is released around `poll` and `wait`, as for sockets.

## Hosts without it: the ENOSYS stub

`wasm/host/stub/` is a tiny component that exports `imre:host/process`,
with every function returning `error-code::unsupported`. `wasm/hello.sh`
composes it for p2 builds with
`wac plug app.wasm --plug imre-process-stub.wasm -o app.portable.wasm`.
The result runs on plain `wasmtime run`, jco or any WASI 0.2 host, and
`subprocess` raises `OSError(ENOSYS)` there. Under imre-host the
unplugged `app.wasm` is used, so the real interface is linked.

## Test

`wasm/examples/subprocess_run.py` runs `subprocess.run(["echo", "hi"],
capture_output=True)`, then `check_output(["sh", "-c", "cat; exit 3"],
input=b"data")` (which raises CalledProcessError with returncode 3 and
output b"data"), then `Popen(["sleep", "5"]).kill()` and `wait()`, which
gives -9. `wasm/test.sh` compares its output with CPython under imre-host
`--allow-process`. It also checks that the plugged `.portable.wasm` under
`wasmtime run` prints the ENOSYS message.

## Order of work

1. WIT (done) and the host component path with `spawn`, pipes, `wait` and
   `kill`, tested with a hand-written guest.
2. The stub component and the `wac plug` step in hello.sh.
3. The runtime's wasip2 subprocess backend and the example in test.sh.

## Status (2026-12-08)

1. Done: imre-host runs components with the interface; `wasm/host/e2e.sh`
   spawns real processes from a wasip2 guest (allowed and denied).
2. The stub builds (`wasm/host/stub`). The `wac plug` step waits on wac
   being installed; e2e.sh skips it until then.
3. Done (`popen/hosted.rs`, runtime feature `host-process`,
   `IMRE_HOST_PROCESS=allow|deny` in hello.sh). The host's pipes become
   ordinary guest file descriptors: each wasi:io stream is registered in
   wasi-libc's descriptor table (`descriptor_table_insert`, with a small
   vtable for read/write streams, blocking flags and fstat), so libc's read,
   write, poll and close work on it. Popen's file objects, communicate(),
   `run`, `check_output` and `call` then use the native code unchanged; only
   the launch and the child's status (try-wait, the exit pollable, kill) go
   through the host. `wasm/examples/subprocess_host.py` covers run, input,
   shell with stderr=STDOUT, exit codes, signals, check, timeouts, a missing
   program, env, cwd, DEVNULL, Popen with communicate, line iteration, poll,
   kill, terminate, wait(timeout), call, piped stdin/stdout, and
   stdin=0/stdout=1/stderr=2; test.sh compares it with CPython under
   imre-host on both fiber backends, and checks the denied path. Not
   supported (OSError ENOSYS): redirects to other descriptors or files,
   preexec_fn, process groups, sessions and umask. argv and cwd are host
   paths, and an explicit `executable=` replaces argv[0]. The vtable layout
   follows wasi-libc at wasi-sdk-34 and must be rechecked on SDK upgrades.
   The default runtime build is unchanged and still runs on stock wasmtime.

## Open decision: redirects to other descriptors and files

`Popen(cmd, stdout=f)` where `f` is a guest file (or `stdout=fd` for any
descriptor other than the same standard one) raises OSError (ENOSYS) on
wasip2. A guest descriptor is an entry in wasi-libc's table inside the
component; the host child cannot inherit it. Two ways to support it:

**A. The host opens the path.** Extend `stdio` with
`file(path, flags)`: the guest passes the redirect target's path and open
mode, and the host opens it for the child.
- The child writes straight to the file: no copying, works with `Popen`
  that outlives the call, and the child sees a real file (seekable,
  `isatty` false, correct size).
- Needs the guest path behind the descriptor: wasi-libc does not keep it,
  so Imre would have to record the path when it opens a file (only Imre's
  own `open()`; descriptors from elsewhere have none).
- Guest paths are relative to preopens; the host must map them to host
  paths and must refuse anything outside the preopened directories, or the
  interface becomes a way around the sandbox. Two kinds of path (guest for
  redirects, host for argv and cwd) in one call is easy to misuse.
- Sockets and other non-file descriptors stay unsupported.

**B. A guest-side pump.** Spawn with a pipe and have the runtime copy
between the pipe and the guest descriptor.
- Works for any guest descriptor (files, sockets, memory pipes) and needs
  no interface change or host path mapping; the sandbox is unchanged.
- Someone has to run the copy. `run`, `call`, `check_output` and
  `communicate` can pump inside their wait loop; a bare `Popen` that the
  program does not wait on would stall once the pipe fills, unless the
  pump runs from every Imre blocking point (or a thread on
  wasip1-threads, which has no imre:host/process today).
- Ordering against the guest's own writes to the same file differs from a
  shared file offset; `stdout=f, stderr=f` interleaving is per chunk.

Recommendation: B for the waiting calls (run, call, check_output,
communicate, wait), which covers most uses without touching the
interface; A only if programs need long-lived `Popen` redirects to files.
