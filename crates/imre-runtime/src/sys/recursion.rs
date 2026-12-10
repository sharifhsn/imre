//! The interpreter's recursion limit is shared; each native thread owns its active frame depth.
use crate::Word;
use crate::{Error, Int, Kind, Str, StrOwner};
use num_traits::ToPrimitive;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicI32, Ordering};

static LIMIT: AtomicI32 = AtomicI32::new(1000);
thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static MODULES: RefCell<Vec<StrOwner>> = const { RefCell::new(Vec::new()) };
}

/// Keep native calls on growable stack segments while they enter Python frames.
pub(crate) fn on_call_stack<T>(call: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(1024 * 1024, 4 * 1024 * 1024, call)
}

/// The synchronous checked entry borrows its caller's arguments and writes its result there.
#[unsafe(no_mangle)]
pub extern "C" fn imre_on_call_stack(
    entry: extern "C" fn(*mut std::ffi::c_void),
    frame: *mut std::ffi::c_void,
) {
    on_call_stack(|| entry(frame));
}

/// Count an attempted entry until its normal or exceptional cleanup leaves the frame.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_enter() {
    let depth = DEPTH.get() + 1;
    DEPTH.set(depth);
    if depth > recursion_limit() as u32 {
        Error::new(Kind::RecursionError, "maximum recursion depth exceeded").raise();
    }
}

/// Release one source frame, including an entry rejected at the limit.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_leave() {
    DEPTH.set(DEPTH.get() - 1);
}

/// The source frames a suspended native fiber has entered and not yet left.
#[derive(Default)]
pub(crate) struct SuspendedFrames {
    depth: u32,
    modules: Vec<StrOwner>,
}

/// Mark the consumer's frames before a fiber's own frames are stacked above them.
pub(crate) fn resume_frames(suspended: SuspendedFrames) -> (u32, usize) {
    let mark = (DEPTH.get(), MODULES.with_borrow(Vec::len));
    DEPTH.set(mark.0 + suspended.depth);
    MODULES.with_borrow_mut(|frames| frames.extend(suspended.modules));
    mark
}

/// Detach a suspended fiber's frames, so its consumer's depth excludes them.
pub(crate) fn suspend_frames(mark: (u32, usize)) -> SuspendedFrames {
    let depth = DEPTH.get().saturating_sub(mark.0);
    DEPTH.set(DEPTH.get() - depth);
    let modules = MODULES.with_borrow_mut(|frames| frames.split_off(mark.1.min(frames.len())));
    SuspendedFrames { depth, modules }
}

/// Run a checked callback whose compiled body does not count its own frame.
pub(crate) fn with_recursion_frame<T>(call: impl FnOnce() -> T) -> Option<T> {
    imre_recursion_enter();
    let result = (crate::objects::exceptions::imre_error_pending() == 0).then(call);
    // Both an entry rejected at the limit and a callback raising an exception leave here.
    imre_recursion_leave();
    result
}

/// Enter a Python source frame whose module name can be inspected by a callee.
///
/// # Safety
/// The compiler transfers one owned reference to its pooled module name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_named_frame_enter(module: *const Str) {
    // SAFETY: the pooled name's reference is transferred to this frame.
    let name = unsafe { StrOwner::from_raw(module) };
    MODULES.with_borrow_mut(|frames| frames.push(name));
    imre_recursion_enter();
}

/// Pop the same frame on both return and exceptional unwind.
#[unsafe(no_mangle)]
pub extern "C" fn imre_named_frame_leave() {
    MODULES.with_borrow_mut(|frames| {
        frames.pop();
    });
    imre_recursion_leave();
}

/// Return a retained module name, or the absent optional string beyond the stack.
///
/// # Safety
/// The caller keeps the tagged Python index alive through the conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sys_getframemodulename(raw: Word) -> Word {
    // SAFETY: the caller roots the index until the query returns.
    let value = unsafe { Int::borrow(raw) };
    let Some(depth) = c_int(&value) else {
        return Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C int",
        )
        .returning(0);
    };
    MODULES.with_borrow(|frames| {
        frames
            .iter()
            .rev()
            .nth(depth.max(0) as usize)
            .map_or(0, |name| StrOwner::into_raw(name.clone()) as Word)
    })
}

/// Convert the Python index to the C int used for a recursion limit or frame depth.
fn c_int(value: &Int) -> Option<i32> {
    if let Some(small) = value.as_small() {
        i32::try_from(small).ok()
    } else {
        value.big().to_i32()
    }
}

pub(crate) fn recursion_limit() -> i32 {
    LIMIT.load(Ordering::Relaxed)
}

pub(crate) fn set_recursion_limit(limit: i32, depth: usize) -> Result<(), Error> {
    if limit < 1 {
        return Err(Error::new(
            Kind::ValueError,
            "recursion limit must be greater or equal than 1",
        ));
    }
    if depth >= limit as usize {
        return Err(Error::new(
            Kind::RecursionError,
            format!(
                "cannot set the recursion limit to {limit} at the recursion depth {depth}: the limit is too low"
            ),
        ));
    }
    LIMIT.store(limit, Ordering::Relaxed);
    Ok(())
}

/// Return the limit observed by the running interpreter.
#[unsafe(no_mangle)]
pub extern "C" fn imre_sys_getrecursionlimit() -> Word {
    Int::from_usize(recursion_limit() as usize).into_raw()
}

/// Change the limit only when the current thread is still below it.
///
/// # Safety
/// The caller keeps its tagged Python integer alive for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_sys_setrecursionlimit(raw: Word) {
    // SAFETY: the caller roots the integer for the duration of this conversion.
    let value = unsafe { Int::borrow(raw) };
    match c_int(&value) {
        None => Error::new(
            Kind::OverflowError,
            "Python int too large to convert to C int",
        )
        .raise(),
        Some(limit) => {
            if let Err(error) = set_recursion_limit(limit, DEPTH.get() as usize) {
                error.raise();
            }
        }
    }
}
