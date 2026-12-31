//! The interpreter's recursion limit is shared; each native thread owns its active frame depth.
use crate::Word;
use crate::{Error, Int, Kind, Str, StrOwner};
use num_traits::ToPrimitive;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicI32, Ordering};

static LIMIT: AtomicI32 = AtomicI32::new(1000);
struct NamedFrame {
    module: StrOwner,
    position: Option<(StrOwner, u32)>,
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static MODULES: RefCell<Vec<NamedFrame>> = const { RefCell::new(Vec::new()) };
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

/// Borrow the active thread's frame counter. Generated code can use it
/// only on this thread, during its lifetime, at a source entry or exit.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_depth_cell() -> *mut u32 {
    DEPTH.with(Cell::as_ptr)
}

/// The process limit remains atomic even when only one thread runs source
/// code. A setter in a nested call must affect the next attempted entry.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_limit_cell() -> *const i32 {
    LIMIT.as_ptr().cast_const()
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

/// A caller can elide a leaf call only when entering the frame would succeed.
/// Leave the counter and exceptions untouched for the normal call on failure.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_available() -> bool {
    DEPTH.get() < recursion_limit() as u32
}

/// Release one source frame, including an entry rejected at the limit.
#[unsafe(no_mangle)]
pub extern "C" fn imre_recursion_leave() {
    DEPTH.set(DEPTH.get() - 1);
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
    MODULES.with_borrow_mut(|frames| {
        frames.push(NamedFrame {
            module: name,
            position: None,
        })
    });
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

/// Save a suspended caller's location after evaluating the call operands.
/// A later call replaces it. Popping a frame releases the last filename.
///
/// # Safety
/// A non-null filename transfers one owned reference to the frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_warning_position(filename: *const Str, line: u32) {
    let location = (!filename.is_null()).then(|| {
        // SAFETY: the caller transferred this reference to its pooled filename.
        (unsafe { StrOwner::from_raw(filename) }, line)
    });
    MODULES.with_borrow_mut(|frames| {
        if let Some(frame) = frames.last_mut() {
            frame.position = location;
        }
    });
}

/// Copy the selected owners before consulting linecache or writing to stderr.
pub(crate) fn warning_caller(depth: usize) -> crate::Result<(StrOwner, StrOwner, u32)> {
    MODULES.with_borrow(|frames| {
        let Some(frame) = frames.iter().rev().nth(depth) else {
            // CPython uses sys's registry beyond the oldest frame.
            return Ok((
                StrOwner::new(Str::new("sys")),
                StrOwner::new(Str::new("<sys>")),
                0,
            ));
        };
        let Some((file, line)) = &frame.position else {
            return Err(Error::new(
                Kind::RuntimeError,
                "warning stacklevel crosses a native call without a source position",
            ));
        };
        Ok((frame.module.clone(), file.clone(), *line))
    })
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
            .map_or(0, |frame| StrOwner::into_raw(frame.module.clone()) as Word)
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

#[cfg(test)]
mod tests {
    use super::{DEPTH, imre_recursion_available, recursion_limit};

    #[test]
    fn leaf_frame_probe_has_no_effect_on_depth() {
        let limit = recursion_limit() as u32;
        let saved = DEPTH.replace(limit - 1);
        let last = imre_recursion_available();
        let previous = DEPTH.replace(limit);
        let full = imre_recursion_available();
        let actual = DEPTH.replace(saved);
        assert!(last && !full);
        assert_eq!((previous, actual), (limit - 1, limit));
    }
}
