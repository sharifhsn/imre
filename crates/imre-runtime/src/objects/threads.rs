//! Native `threading` support: OS threads that share one global interpreter lock.
//!
//! Native objects use non-atomic reference counts, so only the thread holding
//! the lock may touch them. Single-threaded programs never take the lock: it
//! comes into existence when the first thread starts, with the starting
//! thread as its holder. Blocking calls release it through [`allow_threads`].
//!
//! There is no preemption: a thread switches only at a blocking call or a
//! thread operation. Generated code may keep a list's buffer across a loop,
//! so another thread must never run in the middle of one. The compiler gives
//! every releasing call an unknown heap effect for the same reason.
use crate::Word;

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::exceptions::{kind_of, take_pending};
use super::{Error, Kind};
use super::locks::{PrimitiveLock, thread_ident};
use super::words::{OwnedWord, WordKind};
use super::*;

type Callback = unsafe extern "C" fn(*const Word) -> Word;

struct GilState {
    held: bool,
    waiters: usize,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static GIL: Mutex<GilState> = Mutex::new(GilState {
    held: false,
    waiters: 0,
});
static CHANGED: Condvar = Condvar::new();

fn gil() -> MutexGuard<'static, GilState> {
    GIL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn acquire() {
    let mut state = gil();
    if state.held {
        state.waiters += 1;
        while state.held {
            state = CHANGED
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.waiters -= 1;
    }
    state.held = true;
}

fn release() {
    gil().held = false;
    CHANGED.notify_all();
}

/// Run a blocking operation without the interpreter lock. The closure must
/// not touch Python objects; owned Rust data and raw syscalls are fine.
pub(crate) fn allow_threads<R>(f: impl FnOnce() -> R) -> R {
    if !ACTIVE.load(Ordering::Acquire) {
        return f();
    }
    release();
    let result = f();
    // Re-taking the lock can wait on a futex, which sets errno; callers read
    // errno after the closure's syscall, so keep the value it left.
    let saved = errno();
    acquire();
    set_errno(saved);
    result
}

#[cfg(target_vendor = "apple")]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: returns this thread's errno slot.
    unsafe { libc::__error() }
}

#[cfg(not(target_vendor = "apple"))]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: returns this thread's errno slot.
    unsafe { libc::__errno_location() }
}

fn errno() -> libc::c_int {
    // SAFETY: the slot belongs to the current thread.
    unsafe { *errno_location() }
}

fn set_errno(value: libc::c_int) {
    // SAFETY: the slot belongs to the current thread.
    unsafe { *errno_location() = value };
}

/// A join or result timeout: infinity waits forever, a negative or NaN
/// timeout does not wait.
fn wait_limit(timeout: f64) -> Option<Duration> {
    (timeout != f64::INFINITY).then(|| {
        let seconds = if timeout > 0.0 { timeout.min(1e9) } else { 0.0 };
        Duration::from_secs_f64(seconds)
    })
}

fn activate() {
    if !ACTIVE.load(Ordering::Acquire) {
        // The first starter is the only running thread, so it becomes the holder.
        let mut state = gil();
        state.held = true;
        drop(state);
        ACTIVE.store(true, Ordering::Release);
    }
}

/// Moves data the interpreter lock protects into a new OS thread.
struct Locked<T>(T);
// SAFETY: the value is only used by a thread that holds the interpreter lock.
unsafe impl<T> Send for Locked<T> {}

struct Call {
    callback: Callback,
    frame: OwnedWord,
    kind: WordKind,
}

#[derive(Default)]
struct Status {
    started: bool,
    done: bool,
    ident: usize,
    native_id: u64,
}

#[derive(Default)]
struct Shared {
    status: Mutex<Status>,
    changed: Condvar,
}

impl Shared {
    fn status(&self) -> MutexGuard<'_, Status> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn finish(&self) {
        self.status().done = true;
        self.changed.notify_all();
    }

    /// Wait for completion; `None` waits forever. Returns whether it finished.
    fn wait_done(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut status = self.status();
        while !status.done {
            status = match deadline {
                None => self
                    .changed
                    .wait(status)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    self.changed
                        .wait_timeout(status, left)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0
                }
            };
        }
        true
    }
}

pub(super) struct Thread {
    call: RefCell<Option<Call>>,
    name: RefCell<StrOwner>,
    daemon: Cell<bool>,
    shared: Arc<Shared>,
}

/// Non-daemon threads that the shutdown path must join.
static LIVE: Mutex<Vec<Arc<Shared>>> = Mutex::new(Vec::new());
static RUNNING: AtomicUsize = AtomicUsize::new(0);
static COUNTER: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static CURRENT: RefCell<Option<crate::ObjectOwner>> = const { RefCell::new(None) };
    /// Registered before any other runtime TLS in a worker, so it is destroyed
    /// last and releases the lock only after every other TLS owner is gone.
    static HOLDER: Holder = const { Holder };
}

struct Holder;
impl Drop for Holder {
    fn drop(&mut self) {
        release();
    }
}

fn thread_of(handle: &Object) -> &Thread {
    // SAFETY: the compiler passes an exact, rooted thread handle.
    unsafe {
        handle.0.with(|storage| match storage {
            Storage::Thread(thread) => &*std::ptr::from_ref::<Thread>(thread),
            _ => unreachable!("typed thread handle"),
        })
    }
}

fn new_handle(thread: Thread) -> crate::ObjectOwner {
    crate::ObjectOwner::new(Object(StorageCell::new(Storage::Thread(Box::new(thread)))))
}

fn default_name(target: Option<&Str>) -> StrOwner {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
    let text = match target {
        Some(target) => format!("Thread-{n} ({})", target.as_str()),
        None => format!("Thread-{n}"),
    };
    StrOwner::new(Str::new(&text))
}

/// # Safety
/// `frame` is a rooted record that `callback` accepts; it returns one owned
/// word of representation `kind`. `name` and `target` are nullable strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_new(
    callback: Callback,
    frame: *const Word,
    kind: u32,
    name: *const Str,
    target: *const Str,
    daemon: bool,
) -> *const Object {
    // SAFETY: the caller roots the frame; this handle keeps its own reference.
    unsafe { super::records::imre_record_retain(frame) };
    // SAFETY: kind 6 owns the fixed record retained directly above.
    let frame = unsafe { OwnedWord::from_owned(frame as Word, WordKind::new(6)) };
    let name = if name.is_null() {
        // SAFETY: a non-null target is a rooted string.
        default_name((!target.is_null()).then(|| unsafe { &*target }))
    } else {
        // SAFETY: the caller roots the explicit name.
        unsafe { StrOwner::increment_strong_count(name) };
        // SAFETY: the reference acquired above transfers to this owner.
        unsafe { StrOwner::from_raw(name) }
    };
    let thread = Thread {
        call: RefCell::new(Some(Call {
            callback,
            frame,
            kind: WordKind::new(kind),
        })),
        name: RefCell::new(name),
        daemon: Cell::new(daemon),
        shared: Arc::default(),
    };
    crate::ObjectOwner::into_raw(new_handle(thread))
}

fn report(error: crate::ObjectOwner, name: &str) {
    if kind_of(&error) == Kind::SystemExit {
        return;
    }
    let _ = crate::flush_stdout();
    let _ = crate::sys::write_stderr(&format!("Exception in thread {name}:"), true);
    super::exceptions::write_exception_chain(error);
    let _ = crate::sys::flush_stderr();
}

/// # Safety
/// `handle` is a rooted thread handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_start(handle: *const Object) {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    let Some(call) = thread.call.borrow_mut().take() else {
        return Error::new(Kind::RuntimeError, "threads can only be started once").raise();
    };
    activate();
    let shared = thread.shared.clone();
    if !thread.daemon.get() {
        LIVE.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(shared.clone());
    }
    RUNNING.fetch_add(1, Ordering::AcqRel);
    // SAFETY: the handle is rooted; the worker's CURRENT keeps its own reference.
    let owner = unsafe {
        crate::ObjectOwner::increment_strong_count(handle);
        crate::ObjectOwner::from_raw(handle)
    };
    let payload = Locked((call, owner));
    let worker_shared = shared.clone();
    let spawned = std::thread::Builder::new().spawn(move || {
        let payload = payload;
        {
            let mut status = worker_shared.status();
            status.started = true;
            status.ident = thread_ident();
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                status.native_id = super::locks::native_thread_id();
            }
        }
        worker_shared.changed.notify_all();
        acquire();
        HOLDER.with(|_| ());
        let Locked((call, owner)) = payload;
        let name = thread_of(&owner).name.borrow().as_str().to_owned();
        CURRENT.with(|current| *current.borrow_mut() = Some(owner));
        // SAFETY: the compiler paired this thunk with its exact argument record.
        let word = unsafe { (call.callback)(call.frame.word as *const Word) };
        match take_pending() {
            Some(error) => report(error, &name),
            // SAFETY: a successful generated call transfers an exact owned result.
            None => drop(unsafe { OwnedWord::from_owned(word, call.kind) }),
        }
        drop(call);
        CURRENT.with(|current| current.borrow_mut().take());
        RUNNING.fetch_sub(1, Ordering::AcqRel);
        worker_shared.finish();
    });
    match spawned {
        Ok(_) => {
            // CPython's start() returns once the thread is running.
            allow_threads(|| {
                let mut status = shared.status();
                while !status.started {
                    status = shared
                        .changed
                        .wait(status)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            });
        }
        Err(error) => {
            RUNNING.fetch_sub(1, Ordering::AcqRel);
            shared.finish();
            Error::new(
                Kind::RuntimeError,
                &format!("can't start new thread: {error}"),
            )
            .raise();
        }
    }
}

/// # Safety
/// `handle` is a rooted thread handle. An infinite timeout waits forever; a
/// negative one is a non-blocking check.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_join(handle: *const Object, timeout: f64) {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    if thread.call.borrow().is_some() {
        return Error::new(Kind::RuntimeError, "cannot join thread before it is started")
            .raise();
    }
    let current = CURRENT.with(|current| {
        current
            .borrow()
            .as_ref()
            .is_some_and(|owner| std::ptr::eq(crate::ObjectOwner::as_ptr(owner), handle))
    });
    if current {
        return Error::new(Kind::RuntimeError, "cannot join current thread").raise();
    }
    let timeout = wait_limit(timeout);
    let shared = thread.shared.clone();
    allow_threads(|| shared.wait_done(timeout));
}

/// # Safety
/// `handle` is a rooted thread handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_is_alive(handle: *const Object) -> bool {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    let status = thread.shared.status();
    status.started && !status.done
}

/// # Safety
/// `handle` is a rooted thread handle. Returns a new string reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_name(handle: *const Object) -> *const Str {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    StrOwner::into_raw(thread.name.borrow().clone())
}

/// # Safety
/// `handle` is a rooted thread handle and `name` a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_set_name(handle: *const Object, name: *const Str) {
    // SAFETY: the compiler roots both operands.
    let thread = thread_of(unsafe { object(handle) });
    unsafe { StrOwner::increment_strong_count(name) };
    // SAFETY: the reference acquired above transfers to the field.
    *thread.name.borrow_mut() = unsafe { StrOwner::from_raw(name) };
}

/// # Safety
/// `handle` is a rooted thread handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_daemon(handle: *const Object) -> bool {
    // SAFETY: the compiler roots the exact handle.
    thread_of(unsafe { object(handle) }).daemon.get()
}

/// # Safety
/// `handle` is a rooted thread handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_set_daemon(handle: *const Object, daemon: bool) {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    if thread.call.borrow().is_none() {
        return Error::new(Kind::RuntimeError, "cannot set daemon status of active thread")
            .raise();
    }
    thread.daemon.set(daemon);
}

/// `ident` (or `native_id` when `native`); 0 before start, where CPython has None.
///
/// # Safety
/// `handle` is a rooted thread handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_thread_ident(handle: *const Object, native: bool) -> Word {
    // SAFETY: the compiler roots the exact handle.
    let thread = thread_of(unsafe { object(handle) });
    let status = thread.shared.status();
    let value = match (status.started, native) {
        (false, _) => 0,
        (true, false) => status.ident,
        (true, true) => status.native_id as usize,
    };
    Int::from_usize(value).into_raw()
}

/// The running thread's handle; the main thread gets a started "MainThread".
#[unsafe(no_mangle)]
pub extern "C" fn imre_thread_current() -> *const Object {
    CURRENT.with(|current| {
        let mut current = current.borrow_mut();
        let owner = current.get_or_insert_with(|| {
            let shared = Arc::new(Shared::default());
            {
                let mut status = shared.status();
                status.started = true;
                status.ident = thread_ident();
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    status.native_id = super::locks::native_thread_id();
                }
            }
            new_handle(Thread {
                call: RefCell::new(None),
                name: RefCell::new(StrOwner::new(Str::new("MainThread"))),
                daemon: Cell::new(false),
                shared,
            })
        });
        crate::ObjectOwner::into_raw(owner.clone())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_thread_get_ident() -> Word {
    Int::from_usize(thread_ident()).into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_thread_active_count() -> Word {
    Int::from_usize(RUNNING.load(Ordering::Acquire) + 1).into_raw()
}

/// Join every non-daemon thread before the program releases its globals.
#[unsafe(no_mangle)]
pub extern "C" fn imre_threads_shutdown() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    close_pools();
    loop {
        let next = LIVE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop();
        let Some(shared) = next else { break };
        allow_threads(|| shared.wait_done(None));
    }
}

pub(super) struct ReentrantLock {
    lock: PrimitiveLock,
    owner: Cell<usize>,
    count: Cell<usize>,
}

fn new_resource(storage: Storage) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(storage))))
}

/// A `threading.Lock` (or `RLock` when `reentrant`).
#[unsafe(no_mangle)]
pub extern "C" fn imre_lock_new(reentrant: bool) -> *const Object {
    if reentrant {
        new_resource(Storage::ThreadRLock(Box::new(ReentrantLock {
            lock: PrimitiveLock::default(),
            owner: Cell::new(0),
            count: Cell::new(0),
        })))
    } else {
        new_resource(Storage::ThreadLock(Arc::default()))
    }
}

enum LockRef<'a> {
    Plain(Arc<PrimitiveLock>),
    Reentrant(&'a ReentrantLock),
}

fn lock_of<'a>(handle: *const Object) -> LockRef<'a> {
    // SAFETY: the compiler passes an exact, rooted lock handle.
    unsafe {
        object(handle).0.with(|storage| match storage {
            Storage::ThreadLock(lock) => LockRef::Plain(lock.clone()),
            Storage::ThreadRLock(lock) => {
                LockRef::Reentrant(&*std::ptr::from_ref::<ReentrantLock>(lock))
            }
            _ => unreachable!("typed lock handle"),
        })
    }
}

fn wait_for(lock: &PrimitiveLock, blocking: bool, timeout: f64) -> super::exceptions::Result<bool> {
    if !blocking && timeout != -1.0 {
        return Err(Error::new(
            Kind::ValueError,
            "can't specify a timeout for a non-blocking call",
        ));
    }
    if timeout < 0.0 && timeout != -1.0 {
        return Err(Error::new(
            Kind::ValueError,
            "timeout value must be a non-negative number",
        ));
    }
    let limit = (timeout >= 0.0).then(|| Duration::from_secs_f64(timeout.min(1e9)));
    if lock.acquire(false, None) {
        return Ok(true);
    }
    if !blocking {
        return Ok(false);
    }
    Ok(allow_threads(|| lock.acquire(true, limit)))
}

/// # Safety
/// `handle` is a rooted lock. `timeout` is -1 for no limit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_lock_acquire(handle: *const Object, blocking: bool, timeout: f64) -> bool {
    let result = match lock_of(handle) {
        LockRef::Plain(lock) => wait_for(&lock, blocking, timeout),
        LockRef::Reentrant(lock) => {
            let me = thread_ident();
            if lock.count.get() > 0 && lock.owner.get() == me {
                lock.count.set(lock.count.get() + 1);
                Ok(true)
            } else {
                wait_for(&lock.lock, blocking, timeout).inspect(|&acquired| {
                    if acquired {
                        lock.owner.set(me);
                        lock.count.set(1);
                    }
                })
            }
        }
    };
    result.unwrap_or_else(|error| {
        error.raise();
        false
    })
}

/// # Safety
/// `handle` is a rooted lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_lock_release(handle: *const Object) {
    let result = match lock_of(handle) {
        LockRef::Plain(lock) => lock.release(),
        LockRef::Reentrant(lock) => {
            if lock.count.get() == 0 || lock.owner.get() != thread_ident() {
                Err(Error::new(Kind::RuntimeError, "cannot release un-acquired lock"))
            } else {
                lock.count.set(lock.count.get() - 1);
                if lock.count.get() == 0 {
                    lock.owner.set(0);
                    lock.lock.release()
                } else {
                    Ok(())
                }
            }
        }
    };
    if let Err(error) = result {
        error.raise();
    }
}

/// # Safety
/// `handle` is a rooted lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_lock_locked(handle: *const Object) -> bool {
    match lock_of(handle) {
        LockRef::Plain(lock) => lock.locked(),
        LockRef::Reentrant(lock) => lock.count.get() > 0,
    }
}

// ---------------------------------------------------------------------------
// concurrent.futures.ThreadPoolExecutor
//
// Workers are ordinary runtime threads: each holds the interpreter lock while
// it runs a job and waits for the next job with the lock released. A job is a
// call frame bound at submit() (the same thunk Thread uses) and the Future
// that receives its outcome.

/// What a finished call left: its owned result, or the exception it raised.
enum Outcome {
    Value(OwnedWord),
    Raised(crate::ObjectOwner),
}

#[derive(Default)]
struct FutureShared {
    done: Mutex<bool>,
    changed: Condvar,
    /// Written once, under the interpreter lock, before `done` is set.
    outcome: Mutex<Option<Locked<Outcome>>>,
}

impl FutureShared {
    fn finish(&self, outcome: Outcome) {
        *self
            .outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Locked(outcome));
        *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    fn is_done(&self) -> bool {
        *self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut done = self.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            done = match deadline {
                None => self
                    .changed
                    .wait(done)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    self.changed
                        .wait_timeout(done, left)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0
                }
            };
        }
        true
    }
}

pub(super) struct FutureHandle {
    shared: Arc<FutureShared>,
}

struct Job {
    call: Call,
    future: Arc<FutureShared>,
}

#[derive(Default)]
struct Queue {
    jobs: std::collections::VecDeque<Locked<Job>>,
    idle: usize,
    closed: bool,
}

#[derive(Default)]
struct PoolShared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl PoolShared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn close(&self) {
        self.queue().closed = true;
        self.ready.notify_all();
    }

    /// The next job, or None once the pool is closed and drained. Called
    /// without the interpreter lock; jobs are only moved, never touched.
    fn next(&self) -> Option<Locked<Job>> {
        let mut queue = self.queue();
        loop {
            if let Some(job) = queue.jobs.pop_front() {
                return Some(job);
            }
            if queue.closed {
                return None;
            }
            queue.idle += 1;
            queue = self
                .ready
                .wait(queue)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.idle -= 1;
        }
    }
}

pub(super) struct Pool {
    shared: Arc<PoolShared>,
    prefix: String,
    max_workers: usize,
    /// Each worker's completion, for shutdown(wait=True).
    workers: RefCell<Vec<Arc<Shared>>>,
    shut_down: Cell<bool>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        // Like CPython, an unreferenced executor lets its workers finish the
        // queued jobs and exit; nothing waits for them here.
        self.shared.close();
    }
}

/// Executors still able to run jobs; interpreter shutdown closes them all.
static POOLS: Mutex<Vec<std::sync::Weak<PoolShared>>> = Mutex::new(Vec::new());
static POOL_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn pool_of(handle: &Object) -> &Pool {
    // SAFETY: the compiler passes an exact, rooted executor handle.
    unsafe {
        handle.0.with(|storage| match storage {
            Storage::ThreadPool(pool) => &*std::ptr::from_ref::<Pool>(pool),
            _ => unreachable!("typed executor handle"),
        })
    }
}

fn future_of(handle: &Object) -> &FutureHandle {
    // SAFETY: the compiler passes an exact, rooted future handle.
    unsafe {
        handle.0.with(|storage| match storage {
            Storage::Future(future) => &*std::ptr::from_ref::<FutureHandle>(future),
            _ => unreachable!("typed future handle"),
        })
    }
}

/// `ThreadPoolExecutor(max_workers, thread_name_prefix)`. A zero
/// `max_workers` means CPython's default, min(32, cpu_count + 4).
///
/// # Safety
/// `max_workers` is a rooted int; `prefix` is null or a rooted string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pool_new(max_workers: Word, prefix: *const Str) -> *const Object {
    // SAFETY: the compiler passes a rooted canonical integer.
    let requested = unsafe { Int::borrow(max_workers) };
    let requested = requested.as_small().unwrap_or(i64::MAX);
    let max_workers = if requested == 0 {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        32.min(cpus + 4)
    } else if requested < 0 {
        Error::new(Kind::ValueError, "max_workers must be greater than 0").raise();
        return std::ptr::null();
    } else {
        usize::try_from(requested).unwrap_or(usize::MAX)
    };
    // SAFETY: a non-null prefix is a rooted string.
    let given = (!prefix.is_null()).then(|| unsafe { &*prefix }.as_str());
    // CPython numbers only executors that have no prefix.
    let prefix = match given {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => format!(
            "ThreadPoolExecutor-{}",
            POOL_COUNTER.fetch_add(1, Ordering::Relaxed)
        ),
    };
    let shared = Arc::new(PoolShared::default());
    POOLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::downgrade(&shared));
    new_resource(Storage::ThreadPool(Box::new(Pool {
        shared,
        prefix,
        max_workers,
        workers: RefCell::new(Vec::new()),
        shut_down: Cell::new(false),
    })))
}

fn spawn_worker(pool: &Pool) -> Result<(), std::io::Error> {
    let index = pool.workers.borrow().len();
    let name = format!("{}_{index}", pool.prefix);
    let status = Arc::new(Shared::default());
    let queue = pool.shared.clone();
    let worker_status = status.clone();
    let handle = new_handle(Thread {
        call: RefCell::new(None),
        name: RefCell::new(StrOwner::new(Str::new(&name))),
        daemon: Cell::new(false),
        shared: status.clone(),
    });
    let payload = Locked(handle);
    RUNNING.fetch_add(1, Ordering::AcqRel);
    let spawned = std::thread::Builder::new().spawn(move || {
        let payload = payload;
        {
            let mut status = worker_status.status();
            status.started = true;
            status.ident = thread_ident();
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                status.native_id = super::locks::native_thread_id();
            }
        }
        worker_status.changed.notify_all();
        acquire();
        HOLDER.with(|_| ());
        let Locked(handle) = payload;
        CURRENT.with(|current| *current.borrow_mut() = Some(handle));
        while let Some(Locked(job)) = allow_threads(|| queue.next()) {
            let Job { call, future } = job;
            // SAFETY: the compiler paired this thunk with its exact argument record.
            let word = unsafe { (call.callback)(call.frame.word as *const Word) };
            let outcome = match take_pending() {
                Some(error) => Outcome::Raised(error),
                // SAFETY: a successful generated call transfers an exact owned result.
                None => Outcome::Value(unsafe { OwnedWord::from_owned(word, call.kind) }),
            };
            drop(call);
            future.finish(outcome);
            drop(future);
        }
        CURRENT.with(|current| current.borrow_mut().take());
        RUNNING.fetch_sub(1, Ordering::AcqRel);
        worker_status.finish();
    });
    match spawned {
        Ok(_) => {
            // Interpreter shutdown closes the pool, then joins its workers.
            LIVE.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(status.clone());
            pool.workers.borrow_mut().push(status);
            Ok(())
        }
        Err(error) => {
            RUNNING.fetch_sub(1, Ordering::AcqRel);
            Err(error)
        }
    }
}

/// `executor.submit(fn, *args)`: `frame` binds the call; returns a Future.
///
/// # Safety
/// `handle` is a rooted executor and `frame` a rooted record that `callback`
/// accepts, returning one owned word of representation `kind`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pool_submit(
    handle: *const Object,
    callback: Callback,
    frame: *const Word,
    kind: u32,
) -> *const Object {
    // SAFETY: the compiler roots the exact handle.
    let pool = pool_of(unsafe { object(handle) });
    if pool.shut_down.get() {
        Error::new(
            Kind::RuntimeError,
            "cannot schedule new futures after shutdown",
        )
        .raise();
        return std::ptr::null();
    }
    activate();
    // SAFETY: the caller roots the frame; the job keeps its own reference.
    unsafe { super::records::imre_record_retain(frame) };
    // SAFETY: kind 6 owns the fixed record retained directly above.
    let frame = unsafe { OwnedWord::from_owned(frame as Word, WordKind::new(6)) };
    let future = Arc::new(FutureShared::default());
    let job = Job {
        call: Call {
            callback,
            frame,
            kind: WordKind::new(kind),
        },
        future: future.clone(),
    };
    let spawn = {
        let mut queue = pool.shared.queue();
        queue.jobs.push_back(Locked(job));
        // An idle worker takes the job; otherwise grow the pool to its limit.
        queue.idle < queue.jobs.len() && pool.workers.borrow().len() < pool.max_workers
    };
    pool.shared.ready.notify_one();
    if spawn && let Err(error) = spawn_worker(pool) {
        if pool.workers.borrow().is_empty() {
            Error::new(
                Kind::RuntimeError,
                &format!("can't start new thread: {error}"),
            )
            .raise();
            return std::ptr::null();
        }
    }
    new_resource(Storage::Future(Box::new(FutureHandle { shared: future })))
}

/// `executor.shutdown(wait)`: no new jobs; queued jobs still run. With
/// `wait`, returns once every worker has exited.
///
/// # Safety
/// `handle` is a rooted executor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_pool_shutdown(handle: *const Object, wait: bool) {
    // SAFETY: the compiler roots the exact handle.
    let pool = pool_of(unsafe { object(handle) });
    pool.shut_down.set(true);
    pool.shared.close();
    if wait {
        let workers = pool.workers.borrow().clone();
        allow_threads(|| {
            for worker in &workers {
                worker.wait_done(None);
            }
        });
    }
}

/// `future.result(timeout)`: the call's result (a new reference), or its
/// exception raised again. An infinite timeout waits forever.
///
/// # Safety
/// `handle` is a rooted future.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_future_result(handle: *const Object, timeout: f64) -> Word {
    // SAFETY: the compiler roots the exact handle.
    let future = future_of(unsafe { object(handle) });
    let shared = future.shared.clone();
    if !shared.is_done() && !allow_threads(|| shared.wait(wait_limit(timeout))) {
        Error::new(Kind::TimeoutError, "").raise();
        return 0;
    }
    let outcome = shared
        .outcome
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match outcome.as_ref().map(|Locked(outcome)| outcome) {
        Some(Outcome::Value(value)) => value.clone().into_word(),
        Some(Outcome::Raised(error)) => {
            let error = crate::ObjectOwner::as_ptr(error);
            drop(outcome);
            // SAFETY: the future keeps the exception alive; raising acquires a reference.
            unsafe { super::exceptions::imre_exception_raise(error) };
            0
        }
        None => unreachable!("a done future has an outcome"),
    }
}

/// # Safety
/// `handle` is a rooted future.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_future_done(handle: *const Object) -> bool {
    // SAFETY: the compiler roots the exact handle.
    future_of(unsafe { object(handle) }).shared.is_done()
}

/// Close every executor so its workers exit after their queued jobs; the
/// shutdown path then joins them with the other non-daemon threads.
fn close_pools() {
    let pools = std::mem::take(
        &mut *POOLS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for pool in pools.iter().filter_map(std::sync::Weak::upgrade) {
        pool.close();
    }
}
