//! imre-host: a wasmtime 48 embedder for Imre's WASI programs.
//!
//! Wasmtime removed wasi-threads after version 46 (RFC bytecodealliance/rfcs#47):
//! its newer WASI implementation keeps one context per store and cannot share
//! it between threads. This embedder brings `wasi::thread-spawn` back for
//! wasm32-wasip1-threads modules on wasmtime 48, which still supports core
//! shared memory and atomics, so the stack-switching fiber backend keeps
//! working alongside threads.
//!
//! Every thread instantiates the module in its own store against one
//! `SharedMemory`. All stores use a single WASIp1 context (one file table,
//! one set of preopens). A WASI call takes a process-wide lock when it first
//! reaches that context, and a store call hook releases it when the call
//! returns to WebAssembly. `poll_oneoff` with only relative clock timeouts
//! (what nanosleep, and so `time.sleep`, issues) sleeps without the lock, so
//! a sleeping thread does not hold up the others. Other blocking calls (a
//! read from stdin, a poll_oneoff that waits on a descriptor) still hold the
//! lock while they wait, so every other thread's WASI calls stall until they
//! return. wasm32-wasip1 has no sockets, so in practice that is stdin and
//! pipes; a thread waiting on stdin forever blocks the others' I/O.
//!
//! WASI 0.2 components (wasm32-wasip2) run through `component.rs`, which
//! adds the `imre:host/process` interface (child processes) when started
//! with `--allow-process`.
//!
//! usage: imre-host [--dir HOST[::GUEST]]... [--env NAME=VALUE]... [--network]
//!                  [--allow-process] MODULE [ARGS...]

mod component;

use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wasmtime::error::Context;
use wasmtime::{
    Caller, CallHook, Config, Engine, Extern, Linker, Module, Result, SharedMemory, Store, bail,
};
use wasmtime_wasi::p1::WasiP1Ctx;
use wasmtime_wasi::p1::wasi_snapshot_preview1::WasiSnapshotPreview1;
use wasmtime_wasi::{FsPerms, I32Exit, WasiCtxBuilder};
use wiggle::{GuestMemory, GuestPtr};

/// The WASIp1 context every thread uses. Access goes through `WASI_LOCK`.
#[derive(Clone, Copy)]
struct SharedWasi(*mut WasiP1Ctx);
// SAFETY: the context is only dereferenced while holding WASI_LOCK (see
// `Host::wasi`), so no two threads touch it at once.
unsafe impl Send for SharedWasi {}
unsafe impl Sync for SharedWasi {}

/// A lock that one call takes and the store's call hook releases, so the
/// holder is tracked in store data rather than as a guard. It is the futex
/// lock from Rust Atomics and Locks: 0 free, 1 held, 2 held with possible
/// waiters; a release wakes one waiter, and only when there may be one.
struct WasiLock {
    state: AtomicU32,
}

impl WasiLock {
    fn acquire(&self) {
        if self.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return;
        }
        let mut spins = 0;
        while self.state.load(Ordering::Relaxed) == 1 && spins < 100 {
            std::hint::spin_loop();
            spins += 1;
        }
        if self.state.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return;
        }
        while self.state.swap(2, Ordering::Acquire) != 0 {
            // SAFETY: FUTEX_WAIT sleeps while the live atomic still holds 2.
            unsafe {
                libc::syscall(
                    libc::SYS_futex,
                    self.state.as_ptr(),
                    libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG,
                    2u32,
                    std::ptr::null::<libc::timespec>(),
                );
            }
        }
    }

    fn release(&self) {
        if self.state.swap(0, Ordering::Release) == 2 {
            // SAFETY: FUTEX_WAKE only uses the address as a key.
            unsafe {
                libc::syscall(libc::SYS_futex, self.state.as_ptr(), libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG, 1);
            }
        }
    }
}

static WASI_LOCK: WasiLock = WasiLock { state: AtomicU32::new(0) };
/// wasi-threads thread ids are positive and below 2^29; the main thread is 0.
static NEXT_TID: AtomicI32 = AtomicI32::new(1);
const MAX_TID: i32 = 0x1FFF_FFFF;

struct Process {
    engine: Engine,
    module: Module,
    memory: Option<SharedMemory>,
    linker: Linker<Host>,
    wasi: SharedWasi,
}

struct Host {
    process: Arc<Process>,
    holds_wasi: bool,
}

impl Host {
    /// The shared WASI context, taking WASI_LOCK for the rest of this call.
    fn wasi(&mut self) -> &mut WasiP1Ctx {
        if !self.holds_wasi {
            WASI_LOCK.acquire();
            self.holds_wasi = true;
        }
        // SAFETY: WASI_LOCK is held until the call returns to WebAssembly.
        unsafe { &mut *self.process.wasi.0 }
    }
}

const USAGE: &str = "usage: imre-host [--dir HOST[::GUEST]]... [--env NAME=VALUE]... [--network] [--allow-process] MODULE [ARGS...]";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("imre-host: {error:?}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let mut dirs = Vec::new();
    let mut envs = Vec::new();
    let mut network = false;
    let mut allow_process = false;
    let mut args = std::env::args().skip(1);
    let module_path = loop {
        let arg = args.next().context(USAGE)?;
        match arg.as_str() {
            "--dir" => dirs.push(args.next().context("--dir needs a path")?),
            "--env" => {
                let pair = args.next().context("--env needs NAME=VALUE")?;
                let (name, value) = pair.split_once('=').context("--env needs NAME=VALUE")?;
                envs.push((name.to_owned(), value.to_owned()));
            }
            "--network" => network = true,
            "--allow-process" => allow_process = true,
            _ if arg.starts_with("--") => bail!("unknown option {arg}\n{USAGE}"),
            _ => break arg,
        }
    };

    let mut config = Config::new();
    // Threads need shared memory and atomics; the wasmfx fiber backend needs
    // stack switching and its prerequisites. Modules that use neither are
    // unaffected.
    config
        .wasm_threads(true)
        .shared_memory(true)
        .wasm_stack_switching(true)
        .wasm_function_references(true)
        .wasm_exceptions(true)
        .wasm_gc(true)
        .wasm_multi_memory(true);
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let bytes = std::fs::read(&module_path).with_context(|| format!("reading {module_path}"))?;
    let args: Vec<String> = args.collect();
    // A component's preamble has layer 1 where a core module has 0.
    if bytes.get(6..8) == Some(&[1, 0]) {
        return component::run(
            &engine,
            &bytes,
            component::Options {
                module_path: &module_path,
                args: &args,
                envs: &envs,
                dirs: &dirs,
                allow_process,
                network,
            },
        );
    }
    let module = Module::new(&engine, &bytes).with_context(|| format!("loading {module_path}"))?;

    let mut wasi = WasiCtxBuilder::new();
    wasi.inherit_stdio().arg(&module_path).args(&args).envs(&envs);
    for dir in &dirs {
        let (host, guest) = dir.split_once("::").unwrap_or((dir, dir));
        wasi.preopened_dir(host, guest, FsPerms::ReadWrite)
            .with_context(|| format!("opening {host}"))?;
    }
    // Leaked: the context lives as long as the process and every thread's
    // store points at it.
    let wasi = SharedWasi(Box::into_raw(Box::new(wasi.build_p1())));

    // A wasi-threads module imports its memory so that every thread's
    // instance shares it.
    let mut memory = None;
    for import in module.imports() {
        if let Some(ty) = import.ty().memory() {
            if !ty.is_shared() {
                bail!("{}::{} must be a shared memory", import.module(), import.name());
            }
            memory = Some(SharedMemory::new(&engine, ty.clone())?);
        }
    }

    let mut linker = Linker::new(&engine);
    wasmtime_wasi::p1::add_to_linker_sync(&mut linker, Host::wasi)?;
    linker.allow_shadowing(true);
    linker.func_wrap("wasi_snapshot_preview1", "poll_oneoff", poll_oneoff)?;
    linker.func_wrap("wasi", "thread-spawn", |caller: Caller<'_, Host>, start_arg: i32| -> i32 {
        spawn(caller.data().process.clone(), start_arg)
    })?;

    let process = Arc::new(Process { engine, module, memory, linker, wasi });
    let mut store = new_store(&process);
    let instance = instantiate(&process, &mut store)?;
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start")?;
    match start.call(&mut store, ()) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) => match error.downcast_ref::<I32Exit>() {
            Some(I32Exit(code)) => Ok(ExitCode::from(*code as u8)),
            None => Err(error),
        },
    }
}

/// A store for one thread, whose call hook releases WASI_LOCK when a WASI
/// call that took it returns to WebAssembly.
fn new_store(process: &Arc<Process>) -> Store<Host> {
    let mut store = Store::new(&process.engine, Host { process: process.clone(), holds_wasi: false });
    store.call_hook(|mut cx, hook| {
        if let CallHook::ReturningFromHost = hook {
            let host = cx.data_mut();
            if host.holds_wasi {
                host.holds_wasi = false;
                WASI_LOCK.release();
            }
        }
        Ok(())
    });
    store
}

/// Instantiates the module in `store`, against the shared memory if it
/// imports one.
fn instantiate(process: &Process, store: &mut Store<Host>) -> Result<wasmtime::Instance> {
    let mut linker = process.linker.clone();
    if let Some(memory) = &process.memory {
        for import in process.module.imports() {
            if import.ty().memory().is_some() {
                linker.define(&mut *store, import.module(), import.name(), memory.clone())?;
            }
        }
    }
    linker.instantiate(store, &process.module)
}

/// `wasi::thread-spawn`: a new OS thread instantiates the module in its own
/// store and calls `wasi_thread_start(tid, start_arg)`. Returns the thread id,
/// or a negative number when no thread could be created.
fn spawn(process: Arc<Process>, start_arg: i32) -> i32 {
    if process.memory.is_none() {
        return -1;
    }
    // Thread ids are not reused; stop at the wasi-threads limit rather than wrap.
    let Ok(tid) = NEXT_TID.try_update(Ordering::Relaxed, Ordering::Relaxed, |tid| {
        (tid <= MAX_TID).then_some(tid + 1)
    }) else {
        return -1;
    };
    let builder = std::thread::Builder::new().name(format!("wasi-thread-{tid}"));
    let spawned = builder.spawn(move || {
        let outcome = (|| -> Result<()> {
            let mut store = new_store(&process);
            let instance = instantiate(&process, &mut store)?;
            let start = instance.get_typed_func::<(i32, i32), ()>(&mut store, "wasi_thread_start")?;
            start.call(&mut store, (tid, start_arg))
        })();
        // As in the wasi-threads proposal, an exit or a trap on any thread
        // ends the whole process.
        if let Err(error) = outcome {
            match error.downcast_ref::<I32Exit>() {
                Some(I32Exit(code)) => std::process::exit(*code),
                None => {
                    eprintln!("imre-host: thread {tid}: {error:?}");
                    std::process::exit(1);
                }
            }
        }
    });
    if spawned.is_ok() { tid } else { -1 }
}

/// `poll_oneoff`: relative clock timeouts sleep without WASI_LOCK; anything
/// else goes to wasmtime-wasi's implementation under the lock.
fn poll_oneoff(mut caller: Caller<'_, Host>, input: i32, output: i32, count: i32, written: i32) -> Result<i32> {
    let [input, output, count, written] = [input, output, count, written].map(|v| v as u32);
    match caller.get_export("memory") {
        Some(Extern::SharedMemory(memory)) => {
            let data = memory.data();
            let mut guest = GuestMemory::Shared(data);
            if let Some(errno) = relative_clock_poll(&mut guest, input, output, count, written) {
                return Ok(errno);
            }
            locked_poll(caller.data_mut(), &mut guest, input, output, count, written)
        }
        Some(Extern::Memory(memory)) => {
            let (data, host) = memory.data_and_store_mut(&mut caller);
            let mut guest = GuestMemory::Unshared(data);
            if let Some(errno) = relative_clock_poll(&mut guest, input, output, count, written) {
                return Ok(errno);
            }
            locked_poll(host, &mut guest, input, output, count, written)
        }
        _ => bail!("missing required memory export"),
    }
}

fn locked_poll(
    host: &mut Host,
    guest: &mut GuestMemory<'_>,
    input: u32,
    output: u32,
    count: u32,
    written: u32,
) -> Result<i32> {
    let ctx = host.wasi();
    let polled = wasmtime_wasi::runtime::in_tokio(ctx.poll_oneoff(
        guest,
        GuestPtr::new(input),
        GuestPtr::new(output),
        count,
    ));
    match polled {
        Ok(events) => {
            guest.write(GuestPtr::<u32>::new(written), events)?;
            Ok(0)
        }
        Err(error) => Ok(error.downcast()? as i32),
    }
}

/// Serves a poll whose subscriptions are all relative clock timeouts on the
/// realtime or monotonic clock: sleeps until the earliest and reports each
/// that has expired. Returns None to fall back to the locked implementation.
fn relative_clock_poll(guest: &mut GuestMemory<'_>, input: u32, output: u32, count: u32, written: u32) -> Option<i32> {
    const SUBSCRIPTION: u32 = 48;
    const EVENT: u32 = 32;
    if count == 0 {
        return None;
    }
    let read = |guest: &GuestMemory<'_>, at: u32, size: u32| -> Option<u64> {
        let bytes = guest.as_cow(GuestPtr::<[u8]>::new((at, size))).ok()?;
        let mut word = [0u8; 8];
        word[..size as usize].copy_from_slice(&bytes);
        Some(u64::from_le_bytes(word))
    };
    // The guest picks `count`; grow the list as subscriptions are read.
    let mut timeouts = Vec::new();
    for i in 0..count {
        let at = input.checked_add(i.checked_mul(SUBSCRIPTION)?)?;
        let (tag, clock_id, flags) = (read(guest, at + 8, 1)?, read(guest, at + 16, 4)?, read(guest, at + 40, 2)?);
        // tag 0 is a clock subscription; flag 1 is an absolute time.
        if tag != 0 || flags & 1 != 0 || clock_id > 1 {
            return None;
        }
        timeouts.push((read(guest, at, 8)?, read(guest, at + 24, 8)?));
    }
    // Check that every write will fit before sleeping.
    output.checked_add(count.checked_mul(EVENT)?)?;
    let start = Instant::now();
    let earliest = timeouts.iter().map(|&(_, ns)| ns).min().unwrap_or(0);
    std::thread::sleep(Duration::from_nanos(earliest));
    let elapsed = start.elapsed().as_nanos() as u64;
    let mut events = 0u32;
    for &(userdata, ns) in &timeouts {
        if ns <= elapsed {
            // userdata, then error 0 (success) and type 0 (clock).
            let mut event = [0u8; EVENT as usize];
            event[..8].copy_from_slice(&userdata.to_le_bytes());
            guest.copy_from_slice(&event, GuestPtr::<[u8]>::new((output + events * EVENT, EVENT))).ok()?;
            events += 1;
        }
    }
    guest.write(GuestPtr::<u32>::new(written), events).ok()?;
    Some(0)
}
