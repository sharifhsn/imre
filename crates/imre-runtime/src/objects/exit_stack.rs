//! An explicit-close stack of checked, synchronous () -> None callbacks.
//! Dropping an unclosed stack only releases the saved callable owners.
use super::exceptions::{replace_pending, take_pending};
use super::words::WordKind;
use super::*;

type Entry = unsafe extern "C" fn(*const usize) -> u8;

pub(super) struct Callback {
    _owner: OwnedWord,
    entry: Entry,
    context: *const usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_exit_stack_new() -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ExitStack(Vec::new()),
    ))))
}

/// # Safety
/// The caller roots the exact stack and callable record. The adapter and
/// borrowed context are its two-word prefix with the checked () -> None ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exit_stack_push(
    stack: *const Object,
    record: *const usize,
    entry: Entry,
    context: *const usize,
) {
    // SAFETY: the callable is an initialized native record. Its descriptor
    // retains the captured receiver until this registration is released.
    let owner = unsafe { WordKind::new(6).acquire(record as usize) };
    // SAFETY: the exact stack is rooted and no callback runs during this borrow.
    unsafe {
        object(stack).0.with_mut(|storage| {
            let Storage::ExitStack(entries) = storage else {
                unreachable!("typed exit stack")
            };
            entries.push(Callback {
                _owner: owner,
                entry,
                context,
            });
        });
    }
}

/// # Safety
/// The caller supplies a rooted stack. No pending error is live at entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_exit_stack_close(stack: *const Object) {
    // SAFETY: keep the original stack alive even if a callback replaces its field.
    let stack = unsafe { crate::ObjectOwner::acquire_word(stack as usize) };
    let mut failure = None;
    loop {
        // SAFETY: take one owner out of the stack before running any user code.
        let callback = unsafe {
            stack.0.with_mut(|storage| {
                let Storage::ExitStack(entries) = storage else {
                    unreachable!("typed exit stack")
                };
                entries.pop()
            })
        };
        let Some(callback) = callback else { break };
        // SAFETY: the registration roots this exact adapter and context.
        unsafe { (callback.entry)(callback.context) };
        if let Some(error) = take_pending() {
            failure = Some(error);
        }
    }
    replace_pending(failure);
}
