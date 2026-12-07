//! Stackful coroutines for contexts and asyncio.
//!
//! Native targets use `corosensei`. WebAssembly cannot switch native stacks
//! itself, so on wasm the same API runs on the host-neutral `imre_fiber`
//! import module (see `wasm/fiber/README.md`): an i64-valued ABI that is
//! backed either by the stack-switching proposal or by binaryen Asyncify.
//!
//! Only the API the runtime uses is provided: `Coroutine::new`, `resume`,
//! `Yielder::suspend` and `CoroutineResult`. One difference: dropping an
//! unfinished wasm coroutine discards its stack without running destructors
//! (corosensei force-unwinds). The runtime always resumes generator contexts
//! to completion before dropping them, so this only leaks on abandoned tasks.

#[cfg(not(target_family = "wasm"))]
pub(crate) use corosensei::{Coroutine, CoroutineResult, Yielder};

#[cfg(target_family = "wasm")]
pub(crate) use wasm::{Coroutine, CoroutineResult, Yielder};

#[cfg(target_family = "wasm")]
mod wasm {
    use std::cell::Cell;

    #[link(wasm_import_module = "imre_fiber")]
    unsafe extern "C" {
        #[link_name = "new"]
        fn fiber_new(arg: i64) -> i32;
        #[link_name = "resume"]
        fn fiber_resume(id: i32, value: i64) -> i64;
        #[link_name = "done"]
        fn fiber_done(id: i32) -> i32;
        #[link_name = "suspend"]
        fn fiber_suspend(value: i64) -> i64;
        #[link_name = "drop"]
        fn fiber_drop(id: i32);
    }

    /// Every fiber starts here with the address of its boxed start closure.
    #[unsafe(no_mangle)]
    extern "C" fn imre_fiber_entry(arg: i64) -> i64 {
        // SAFETY: `Coroutine::new` leaked exactly this box and passed its address.
        let start = unsafe { Box::from_raw(arg as usize as *mut Box<dyn FnOnce()>) };
        start();
        0
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum CoroutineResult<Yield, Return> {
        Yield(Yield),
        Return(Return),
    }

    /// Values cross the switch through these slots; the ABI only moves i64s.
    struct Slots<Input, Yield, Return> {
        input: Cell<Option<Input>>,
        yielded: Cell<Option<Yield>>,
        returned: Cell<Option<Return>>,
    }

    pub struct Yielder<Input, Yield> {
        input: *const Cell<Option<Input>>,
        yielded: *const Cell<Option<Yield>>,
    }

    impl<Input, Yield> Yielder<Input, Yield> {
        /// Yield `value` to the resumer and return the next resume's input.
        pub fn suspend(&self, value: Yield) -> Input {
            // SAFETY: the slots outlive the fiber; the owning Coroutine drops
            // the fiber before freeing them.
            unsafe {
                (*self.yielded).set(Some(value));
                fiber_suspend(0);
                (*self.input).take().expect("resume supplied an input")
            }
        }
    }

    pub struct Coroutine<Input, Yield, Return> {
        id: i32,
        finished: bool,
        slots: Box<Slots<Input, Yield, Return>>,
    }

    impl<Input: 'static, Yield: 'static, Return: 'static> Coroutine<Input, Yield, Return> {
        pub fn new<F>(body: F) -> Self
        where
            F: FnOnce(&Yielder<Input, Yield>, Input) -> Return + 'static,
        {
            let slots = Box::new(Slots {
                input: Cell::new(None),
                yielded: Cell::new(None),
                returned: Cell::new(None),
            });
            let raw: *const Slots<Input, Yield, Return> = &*slots;
            let start: Box<dyn FnOnce()> = Box::new(move || {
                // SAFETY: see Yielder::suspend.
                let slots = unsafe { &*raw };
                let yielder = Yielder {
                    input: &slots.input,
                    yielded: &slots.yielded,
                };
                let first = slots.input.take().expect("first resume supplied an input");
                slots.returned.set(Some(body(&yielder, first)));
            });
            let arg = Box::into_raw(Box::new(start)) as usize as i64;
            // SAFETY: the entry point takes ownership of `arg` on first resume.
            let id = unsafe { fiber_new(arg) };
            Self {
                id,
                finished: false,
                slots,
            }
        }

        pub fn resume(&mut self, input: Input) -> CoroutineResult<Yield, Return> {
            assert!(!self.finished, "resumed a finished coroutine");
            self.slots.input.set(Some(input));
            // SAFETY: `id` is live until drop.
            unsafe {
                fiber_resume(self.id, 0);
                if fiber_done(self.id) != 0 {
                    self.finished = true;
                    CoroutineResult::Return(self.slots.returned.take().expect("fiber returned"))
                } else {
                    CoroutineResult::Yield(self.slots.yielded.take().expect("fiber yielded"))
                }
            }
        }
    }

    impl<Input, Yield, Return> Drop for Coroutine<Input, Yield, Return> {
        fn drop(&mut self) {
            // SAFETY: the fiber is never resumed again.
            unsafe { fiber_drop(self.id) };
        }
    }
}
