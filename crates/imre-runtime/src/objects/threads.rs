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
    acquire();
    result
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
/// `handle` is a rooted thread handle. A negative timeout waits forever.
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
    let timeout = (timeout >= 0.0).then(|| Duration::from_secs_f64(timeout.min(1e9)));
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
