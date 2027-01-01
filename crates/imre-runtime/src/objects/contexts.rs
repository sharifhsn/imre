//! Synchronous context managers suspend their native frame at a bare yield.
//! Each resume restores the caller's dynamically active exception and yielder.
use crate::Word;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::fiber::{Coroutine, CoroutineResult, Yielder};

use super::exceptions::{
    active_exception, propagates_context_exception, replace_pending, swap_active, take_pending,
    wrap_stop_iteration,
};
use super::records::imre_record_retain;
use super::words::WordKind;
use super::*;

type Signal = Option<crate::ObjectOwner>;
type Fiber = Coroutine<Signal, (), Signal>;
type Callback = unsafe extern "C" fn(*const Word) -> Word;

thread_local! {
    static CURRENT: Cell<*const Yielder<Signal, ()>> = const { Cell::new(std::ptr::null()) };
    static OWNER: Cell<*const Manager> = const { Cell::new(std::ptr::null()) };
}

pub(super) struct Manager {
    fiber: RefCell<Option<Fiber>>,
    active: RefCell<Signal>,
    entered: Cell<bool>,
    generator: Cell<bool>,
    closing: Cell<bool>,
    item: RefCell<Option<OwnedWord>>,
}

impl Manager {
    /// Take the yielded word with its original representation, including
    /// across early returns from callers holding the cursor as a value.
    pub(super) fn pull(&self) -> Result<Option<OwnedWord>, Error> {
        let Ok(fiber) = self.fiber.try_borrow() else {
            return Err(Error::new(Kind::ValueError, "generator already executing"));
        };
        if fiber.is_none() {
            return Ok(None);
        }
        drop(fiber);
        match self.resume_generator() {
            CoroutineResult::Yield(()) => Ok(Some(self.item.take().expect("generator item"))),
            CoroutineResult::Return(None) => Ok(None),
            CoroutineResult::Return(Some(error)) => Err(Error::raised(error)),
        }
    }

    fn resume_generator(&self) -> CoroutineResult<(), Signal> {
        self.generator.set(true);
        // Standalone generators suspend outside handlers and cleanup. They
        // inherit the current consumer's active exception on *each* pull.
        // A context manager can suspend inside its own handler and therefore
        // always uses resume() with an independent exception slot.
        let active = active_exception();
        if active.is_none() {
            let result = self.resume_fiber(None);
            debug_assert!(active_exception().is_none());
            result
        } else {
            *self.active.borrow_mut() = active;
            let result = self.resume(None);
            self.active.take();
            result
        }
    }

    fn resume(&self, signal: Signal) -> CoroutineResult<(), Signal> {
        let mut saved = self.active.take();
        swap_active(&mut saved);
        let result = self.resume_fiber(signal);
        swap_active(&mut saved);
        *self.active.borrow_mut() = saved;
        result
    }

    #[inline]
    fn resume_fiber(&self, signal: Signal) -> CoroutineResult<(), Signal> {
        let previous = CURRENT.get();
        let owner = OWNER.replace(self);
        let result = self
            .fiber
            .borrow_mut()
            .as_mut()
            .expect("live context")
            .resume(signal);
        CURRENT.set(previous);
        OWNER.set(owner);
        if matches!(result, CoroutineResult::Return(_)) {
            self.fiber.take();
        }
        result
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        if self.generator.get() && self.fiber.get_mut().is_some() {
            // A direct consumer can stop after any pull. Resume the compiler's
            // close edge so the native stack releases all of its local owners.
            let pending = take_pending();
            self.closing.set(true);
            *self.active.borrow_mut() = active_exception();
            let result = self.resume(None);
            debug_assert!(matches!(result, CoroutineResult::Return(_)));
            replace_pending(pending);
        }
    }
}

unsafe fn manager(handle: *const Object) -> Rc<Manager> {
    // SAFETY: clone the private owner before entering arbitrary language code.
    unsafe {
        object(handle).0.with(|storage| match storage {
            Storage::GeneratorContext(manager) => manager.clone(),
            _ => unreachable!("typed context manager"),
        })
    }
}

/// # Safety
/// The caller roots an exact argument tuple for the supplied native thunk.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_context_new(callback: Callback, frame: *const Word) -> *const Object {
    // SAFETY: the fiber keeps one independent frame owner until its body completes.
    unsafe { imre_record_retain(frame) };
    // SAFETY: the preceding retain transferred one native record owner.
    let frame = unsafe { OwnedWord::from_owned(frame as Word, WordKind::new(6)) };
    let fiber = Coroutine::new(move |yielder, _| {
        CURRENT.set(yielder);
        // SAFETY: the frame roots this thunk's exact parameters.
        unsafe { callback(frame.word as *const Word) };
        drop(frame);
        take_pending().map(|error| wrap_stop_iteration(error, "generator raised StopIteration"))
    });
    let manager = Rc::new(Manager {
        fiber: RefCell::new(Some(fiber)),
        active: RefCell::default(),
        entered: Cell::new(false),
        generator: Cell::new(false),
        closing: Cell::new(false),
        item: RefCell::default(),
    });
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::GeneratorContext(manager),
    ))))
}

/// # Safety
/// The handle roots a native context manager throughout its entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_context_enter(handle: *const Object) {
    // SAFETY: the caller roots the exact manager handle through this operation.
    let manager = unsafe { manager(handle) };
    if manager.entered.replace(true) {
        // contextlib deletes its original arguments on the first entry.
        // A second entry fails before the generator can run again.
        return Error::new(
            Kind::AttributeError,
            "'_GeneratorContextManager' object has no attribute 'args'",
        )
        .returning(());
    }
    *manager.active.borrow_mut() = active_exception();
    match manager.resume(None) {
        CoroutineResult::Yield(()) => {}
        CoroutineResult::Return(Some(error)) => replace_pending(Some(error)),
        CoroutineResult::Return(None) => {
            Error::new(Kind::RuntimeError, "generator didn't yield").returning(())
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_context_yield() {
    let yielder = CURRENT.get();
    assert!(!yielder.is_null(), "yield outside its context manager");
    // SAFETY: CURRENT is installed only while this native generator is running.
    let signal = unsafe { &*yielder }.suspend(());
    CURRENT.set(yielder);
    // The common next() transition exchanges no exception. Leave the
    // ownership cell alone in that case. An injected exception or a
    // pending caller error still needs the full exchange.
    if signal.is_some() || super::exceptions::imre_error_pending() != 0 {
        replace_pending(signal);
    }
}

fn exit(manager: &Manager, error: Signal) -> bool {
    if manager.fiber.borrow().is_none() {
        return true;
    }
    match manager.resume(error.clone()) {
        CoroutineResult::Return(None) => true,
        CoroutineResult::Return(Some(raised))
            if error.is_some_and(|e| propagates_context_exception(&raised, &e)) =>
        {
            false
        }
        CoroutineResult::Return(Some(raised)) => {
            replace_pending(Some(raised));
            false
        }
        CoroutineResult::Yield(()) => {
            Error::new(Kind::RuntimeError, "generator didn't stop").returning(false)
        }
    }
}

/// # Safety
/// The handle roots an entered or already exhausted native context manager.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_context_exit(handle: *const Object) {
    // SAFETY: the caller roots the exact manager handle through this operation.
    let manager = unsafe { manager(handle) };
    exit(&manager, None);
}

/// # Safety
/// Both handles remain rooted until the generator finishes its exception path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_context_throw(handle: *const Object, error: *const Object) -> u32 {
    // SAFETY: acquire the injected exception independently of the caller's handler.
    let error = unsafe { crate::ObjectOwner::acquire_word(error as Word) };
    // SAFETY: the caller roots the exact manager handle through this operation.
    let manager = unsafe { manager(handle) };
    u32::from(exit(&manager, Some(error)))
}

/// Suspends at a typed yield; false asks the generated frame to close.
///
/// # Safety
/// The generated caller roots a word of the specified representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_generator_yield(word: Word, kind: u32) -> u32 {
    let owner = OWNER.get();
    // SAFETY: resume installs the manager for the entire dynamic extent of its frame.
    let owner = unsafe { owner.as_ref() }.expect("yield outside a generator");
    if owner.closing.get() {
        // A cleanup exception may have redirected control into an outer
        // handler. Drop must never leave a suspended native stack behind.
        return Error::new(Kind::RuntimeError, "generator ignored GeneratorExit").returning(0);
    }
    // SAFETY: the caller roots a word of exactly this representation.
    let value = unsafe { WordKind::new(kind).acquire(word) };
    *owner.item.borrow_mut() = Some(value);
    imre_context_yield();
    u32::from(!owner.closing.get())
}

/// # Safety
/// The caller supplies a rooted generator frame with a checked item layout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_generator_cursor(handle: *const Object) -> *const Object {
    // SAFETY: acquire the manager independently before releasing its handle.
    let owner = unsafe { manager(handle) };
    crate::ObjectOwner::into_raw(itertools::adapter(itertools::Adapter::Producer(owner)))
}

/// Runs the producer until it yields, raises, or finishes.
///
/// # Safety
/// The handle roots a generator created for this direct consumer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_generator_next(handle: *const Object) -> u32 {
    // SAFETY: the caller roots this exact manager throughout the pull.
    let owner = unsafe { manager(handle) };
    if owner.fiber.borrow().is_none() {
        return 0;
    }
    match owner.resume_generator() {
        CoroutineResult::Yield(()) => 1,
        CoroutineResult::Return(None) => 0,
        CoroutineResult::Return(Some(error)) => {
            replace_pending(Some(error));
            0
        }
    }
}

/// Transfers the new item to its consumer, without conflating None with exhaustion.
///
/// # Safety
/// The caller has completed one successful pull and takes the item exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_generator_take(handle: *const Object) -> Word {
    // Unlike a resume, transferring a ready word cannot reenter Python.
    // SAFETY: the handle roots this storage until the owner is transferred.
    unsafe {
        object(handle).0.with(|storage| {
            let Storage::GeneratorContext(owner) = storage else {
                unreachable!("typed generator")
            };
            owner
                .item
                .take()
                .expect("successful generator pull")
                .into_word()
        })
    }
}
