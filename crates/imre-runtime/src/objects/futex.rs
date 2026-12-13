//! A futex-based lock, after chapter 9 of Mara Bos's *Rust Atomics and Locks*.
//!
//! [`RawLock`] is one `AtomicU32`: 0 unlocked, 1 locked, 2 locked with
//! possible waiters. An uncontended acquire and release are one atomic
//! operation each; a release makes a system call only when someone may be
//! waiting, and then wakes one waiter. The lock has no owner, so any thread
//! may release it, which Python's primitive locks require.
//!
//! [`wait`] and [`wake_one`] are the futex operations: the Linux system call,
//! WebAssembly's `memory.atomic.wait32`/`notify` when the module has threads,
//! and a small table of condition variables elsewhere.
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const UNLOCKED: u32 = 0;
const LOCKED: u32 = 1;
const CONTENDED: u32 = 2;

pub(crate) struct RawLock {
    state: AtomicU32,
}

impl RawLock {
    pub(crate) const fn new() -> Self {
        Self {
            state: AtomicU32::new(UNLOCKED),
        }
    }

    pub(crate) fn locked(&self) -> bool {
        self.state.load(Ordering::Relaxed) != UNLOCKED
    }

    pub(crate) fn try_acquire(&self) -> bool {
        self.state
            .compare_exchange(UNLOCKED, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// Acquire, waiting at most `timeout` (forever when `None`).
    pub(crate) fn acquire(&self, timeout: Option<Duration>) -> bool {
        self.try_acquire() || self.acquire_contended(timeout)
    }

    #[cold]
    fn acquire_contended(&self, timeout: Option<Duration>) -> bool {
        // A short spin catches a holder that is about to release.
        let mut spins = 0;
        while self.state.load(Ordering::Relaxed) == LOCKED && spins < 100 {
            std::hint::spin_loop();
            spins += 1;
        }
        if self.try_acquire() {
            return true;
        }
        let deadline = timeout.map(|limit| Instant::now().checked_add(limit));
        while self.state.swap(CONTENDED, Ordering::Acquire) != UNLOCKED {
            let remaining = match deadline {
                None => None,
                // A deadline past Instant's range waits forever.
                Some(None) => None,
                Some(Some(at)) => match at.checked_duration_since(Instant::now()) {
                    Some(left) if !left.is_zero() => Some(left),
                    // Timed out. The state stays CONTENDED, which costs the
                    // holder one extra wake at most.
                    _ => return false,
                },
            };
            wait(&self.state, CONTENDED, remaining);
        }
        true
    }

    /// Release; returns false if the lock was not held.
    pub(crate) fn release(&self) -> bool {
        match self.state.swap(UNLOCKED, Ordering::Release) {
            UNLOCKED => false,
            CONTENDED => {
                wake_one(&self.state);
                true
            }
            _ => true,
        }
    }

    /// Mark the lock held without waiting, for a thread that already owns
    /// everything it protects (the first thread to start, or a forked child).
    pub(crate) fn force(&self, held: bool) {
        self.state
            .store(if held { LOCKED } else { UNLOCKED }, Ordering::Release);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn wait(atomic: &AtomicU32, expected: u32, timeout: Option<Duration>) {
    let spec = timeout.map(|limit| libc::timespec {
        tv_sec: limit.as_secs().min(libc::time_t::MAX as u64) as libc::time_t,
        tv_nsec: limit.subsec_nanos() as _,
    });
    let spec_ptr = spec
        .as_ref()
        .map_or(std::ptr::null(), |s| s as *const libc::timespec);
    // SAFETY: FUTEX_WAIT reads the live atomic and an optional relative
    // timeout; it returns on a wake, a changed value, a signal or the timeout.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            atomic.as_ptr(),
            libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG,
            expected,
            spec_ptr,
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn wake_one(atomic: &AtomicU32) {
    // SAFETY: FUTEX_WAKE only uses the address as a key.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            atomic.as_ptr(),
            libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
            1,
        );
    }
}

#[cfg(all(target_family = "wasm", target_feature = "atomics"))]
unsafe extern "C" {
    fn imre_futex_wait(address: *mut u32, expected: u32, timeout_ns: i64) -> i32;
    fn imre_futex_wake(address: *mut u32, count: u32) -> u32;
}

#[cfg(all(target_family = "wasm", target_feature = "atomics"))]
pub(crate) fn wait(atomic: &AtomicU32, expected: u32, timeout: Option<Duration>) {
    let ns = timeout.map_or(-1, |limit| {
        i64::try_from(limit.as_nanos()).unwrap_or(i64::MAX)
    });
    // SAFETY: memory.atomic.wait32 on a live, aligned atomic in shared memory.
    unsafe { imre_futex_wait(atomic.as_ptr(), expected, ns) };
}

#[cfg(all(target_family = "wasm", target_feature = "atomics"))]
pub(crate) fn wake_one(atomic: &AtomicU32) {
    // SAFETY: memory.atomic.notify only uses the address as a key.
    unsafe { imre_futex_wake(atomic.as_ptr(), 1) };
}

/// Other targets: waiters sleep on one of a few condition variables chosen by
/// address. A wake notifies every waiter on that slot; each rechecks its value.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    all(target_family = "wasm", target_feature = "atomics")
)))]
mod table {
    use std::sync::{Condvar, Mutex};
    pub(super) struct Slot {
        pub(super) lock: Mutex<()>,
        pub(super) changed: Condvar,
    }
    #[allow(clippy::declare_interior_mutable_const)]
    const SLOT: Slot = Slot {
        lock: Mutex::new(()),
        changed: Condvar::new(),
    };
    pub(super) static SLOTS: [Slot; 16] = [SLOT; 16];
    pub(super) fn slot(address: *const u32) -> &'static Slot {
        &SLOTS[(address as usize >> 2) % SLOTS.len()]
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    all(target_family = "wasm", target_feature = "atomics")
)))]
pub(crate) fn wait(atomic: &AtomicU32, expected: u32, timeout: Option<Duration>) {
    let slot = table::slot(atomic.as_ptr());
    let guard = slot
        .lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Checked under the slot lock, which wake_one also takes, so a wake
    // between the check and the sleep is not lost.
    if atomic.load(Ordering::Relaxed) != expected {
        return;
    }
    match timeout {
        Some(limit) => drop(slot.changed.wait_timeout(guard, limit)),
        None => drop(slot.changed.wait(guard)),
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    all(target_family = "wasm", target_feature = "atomics")
)))]
pub(crate) fn wake_one(atomic: &AtomicU32) {
    let slot = table::slot(atomic.as_ptr());
    drop(
        slot.lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    slot.changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::RawLock;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn counts_under_contention() {
        let lock = Arc::new(RawLock::new());
        let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (lock, count) = (lock.clone(), count.clone());
                std::thread::spawn(move || {
                    for _ in 0..20_000 {
                        assert!(lock.acquire(None));
                        // A non-atomic read-modify-write that only the lock keeps exact.
                        let v = count.load(std::sync::atomic::Ordering::Relaxed);
                        count.store(v + 1, std::sync::atomic::Ordering::Relaxed);
                        assert!(lock.release());
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 80_000);
        assert!(!lock.locked());
    }

    #[test]
    fn timed_acquire_gives_up() {
        let lock = RawLock::new();
        assert!(lock.acquire(None));
        let start = Instant::now();
        assert!(!lock.acquire(Some(Duration::from_millis(30))));
        assert!(start.elapsed() >= Duration::from_millis(30));
        assert!(lock.release());
        assert!(!lock.release());
    }
}
