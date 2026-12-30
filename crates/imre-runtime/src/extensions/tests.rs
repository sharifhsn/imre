use super::*;
use crate::objects::exceptions::{imre_exception_cause, imre_exception_matches};

const EXPORT: Export = Export {
    init,
    name: c"noop".as_ptr(),
    argc: 0,
    returns: 0,
};

thread_local! {
    static INITIALIZED: Cell<usize> = const { Cell::new(0) };
    static RELEASED: Cell<usize> = const { Cell::new(0) };
    static REENTERED: Cell<bool> = const { Cell::new(false) };
    static FOUND_DURING_FREE: Cell<Py> = const { Cell::new(Py::NULL) };
    static RESET_DURING_INIT: Cell<bool> = const { Cell::new(false) };
    static METHOD_CALLED: Cell<bool> = const { Cell::new(false) };
    static FIRST: Cell<*const Binding> = const { Cell::new(std::ptr::null()) };
    static SECOND: Cell<*const Binding> = const { Cell::new(std::ptr::null()) };
    static DEFINITION: ModuleDef = const { ModuleDef {
        base: 0, name: c"probe".as_ptr(), doc: std::ptr::null(), size: -1,
        methods: [
            MethodDef { name: EXPORT.name, function: Some(noop), flags: 1, doc: std::ptr::null() },
            MethodDef {
                name: c"noargs".as_ptr(), function: Some(noop), flags: 4, // METH_NOARGS
                doc: std::ptr::null(),
            },
            MethodDef { name: std::ptr::null(), function: None, flags: 0, doc: std::ptr::null() },
        ].as_ptr(),
        slots: std::ptr::null(), traverse: std::ptr::null(),
        clear: std::ptr::null(), free: Some(free),
    }};
}

unsafe extern "C" fn noop(_: Py, _: Py) -> Py {
    METHOD_CALLED.set(true);
    Py::NONE
}

fn lookup(cell: &'static std::thread::LocalKey<Cell<*const Binding>>) -> Option<Binding> {
    // SAFETY: each cell is exclusively paired with EXPORT and live through clear.
    cell.with(|cell| unsafe { acquire_binding(&EXPORT, cell.as_ptr()) })
}

fn take_matches(kind: Kind) -> bool {
    let pending = imre_error_take();
    if pending.is_null() {
        return false;
    }
    // SAFETY: take transferred one owned exception.
    unsafe {
        let matches = imre_exception_matches(pending, kind as u32) != 0;
        imre_object_release(pending);
        matches
    }
}

unsafe extern "C" fn init() -> Py {
    INITIALIZED.set(INITIALIZED.get() + 1);
    if RESET_DURING_INIT.take() {
        imre_extension_clear();
        imre_extension_enter();
        lookup(&FIRST);
    }
    // SAFETY: the test keeps this thread's definition alive through explicit teardown.
    DEFINITION.with(|definition| unsafe { imre_py_module_create(definition) })
}

unsafe extern "C" fn free(_: *mut c_void) {
    RELEASED.set(RELEASED.get() + 1);
    let empty = FIRST.get().is_null() && SECOND.get().is_null();
    FOUND_DURING_FREE.set(lookup(&SECOND).map_or(Py::NULL, |b| b.root.module.as_py()));
    REENTERED.set(take_matches(Kind::RuntimeError) && empty);
    Error::new(Kind::IndexError, "cleanup error").raise();
}

#[test]
fn cleanup_reentry_keeps_original_exception() {
    // SAFETY: these two calls share one definition and static initializer.
    unsafe {
        imre_extension_import(init);
        imre_extension_import(init);
    }
    assert_eq!(INITIALIZED.get(), 1);
    assert!(lookup(&FIRST).is_some());
    assert!(FIRST.get().is_null(), "unscoped lookup must not publish");
    Error::new(Kind::ValueError, "program error").raise();
    imre_extension_clear();
    assert!(take_matches(Kind::ValueError));
    assert_eq!(INITIALIZED.get(), 1);
    assert_eq!(RELEASED.get(), 1);
    assert!(REENTERED.get());
    imre_extension_clear();
    assert_eq!(RELEASED.get(), 1);
    assert_eq!(imre_error_pending(), 0);
}

#[test]
fn nested_checked_entry_borrows_the_module_until_outer_cleanup() {
    assert!(imre_extension_enter());
    // SAFETY: init creates an owned module with a definition live on this thread.
    unsafe { imre_extension_import(init) };
    assert!(!imre_extension_enter());
    // SAFETY: the same initializer and definition remain valid in the nested entry.
    unsafe { imre_extension_import(init) };
    assert_eq!(INITIALIZED.get(), 1);
    assert_eq!(RELEASED.get(), 0);
    assert!(lookup(&FIRST).is_some());
    assert!(lookup(&SECOND).is_some());
    assert!(!FIRST.get().is_null() && !SECOND.get().is_null());
    Error::new(Kind::ValueError, "outer exception").raise();
    let original = imre_error_take();
    // SAFETY: taking the pending exception transferred a live reference to original.
    unsafe { imre_error_set(original) };
    imre_extension_clear();
    let after = imre_error_take();
    assert_eq!(after, original);
    // SAFETY: each take transferred its own reference to the same exception.
    unsafe {
        imre_object_release(after);
        imre_object_release(original);
    }
    assert_eq!(RELEASED.get(), 1);
    assert!(REENTERED.get(), "free must see both cells invalidated");
    assert!(imre_extension_enter());
    // SAFETY: the initializer and thread-local definition also outlive this new entry.
    unsafe { imre_extension_import(init) };
    imre_extension_clear();
    assert_eq!(INITIALIZED.get(), 2);
    assert_eq!(RELEASED.get(), 2);
}

fn check_deferred_free(old: Binding) {
    let current = lookup(&FIRST).unwrap().root.module.as_py();
    assert!(old.root.module.as_py() != current);
    assert!(lookup(&SECOND).unwrap().root.module.as_py() == current);
    let published = (FIRST.get(), SECOND.get());
    assert_eq!(RELEASED.get(), 0, "active call still owns the old module");
    Error::new(Kind::ValueError, "error during call").raise();
    drop(old);
    assert_eq!(RELEASED.get(), 1);
    assert!(take_matches(Kind::ValueError));
    assert!(FOUND_DURING_FREE.get() == current);
    assert_eq!((FIRST.get(), SECOND.get()), published);
    imre_extension_clear();
    assert!(REENTERED.get());
    assert_eq!(RELEASED.get(), 2);
    assert_eq!(INITIALIZED.get(), 2);
}

#[test]
fn in_flight_call_survives_clear_and_mod_free_sees_new_registry() {
    assert!(imre_extension_enter());
    lookup(&FIRST).unwrap();
    let active = lookup(&FIRST).unwrap();
    // SAFETY: the active binding owns the cache and this call has no arguments.
    unsafe {
        with_arguments(&active.root.arguments, std::ptr::null(), 0, |_| {
            imre_extension_clear();
            assert!(FIRST.get().is_null());
            assert!(imre_extension_enter());
            lookup(&FIRST).unwrap();
        });
    }
    check_deferred_free(active);
}

#[test]
fn initializer_cannot_publish_over_its_reentrant_replacement() {
    assert!(imre_extension_enter());
    RESET_DURING_INIT.set(true);
    let active = lookup(&FIRST).unwrap();
    assert!(!FIRST.get().is_null(), "expected reentrant publication");
    check_deferred_free(active);
}

#[test]
fn unsupported_convention_never_runs_or_populates_a_cell() {
    const NOARGS: Export = Export {
        name: c"noargs".as_ptr(),
        ..EXPORT
    };
    thread_local! {
        static CELL: Cell<*const Binding> = const { Cell::new(std::ptr::null()) };
    }
    assert!(imre_extension_enter());
    for _ in 0..2 {
        // SAFETY: this zero-argument export and its cell live through clear.
        CELL.with(|cell| unsafe {
            imre_extension_invoke(&NOARGS, cell.as_ptr(), std::ptr::null_mut())
        });
        assert!(take_matches(Kind::SystemError));
        assert!(CELL.get().is_null());
        assert!(!METHOD_CALLED.get());
    }
    imre_extension_clear();
}

#[test]
fn c_results_obey_the_pending_exception_contract() {
    Error::new(Kind::ValueError, "callback error").raise();
    // SAFETY: NULL with an existing exception propagates it unchanged.
    assert!(unsafe { checked_result(Py::NULL) }.is_none());
    assert!(take_matches(Kind::ValueError));
    // SAFETY: NULL without an existing exception is a C method protocol error.
    assert!(unsafe { checked_result(Py::NULL) }.is_none());
    assert!(take_matches(Kind::SystemError));
    Error::new(Kind::ValueError, "callback error").raise();
    // SAFETY: a returned immortal None represents success with an illegal pending error.
    assert!(unsafe { checked_result(Py::NONE) }.is_none());
    let error = imre_error_take();
    // SAFETY: the pending slot transfers the SystemError, which owns its original cause.
    unsafe {
        assert_ne!(imre_exception_matches(error, Kind::SystemError as u32), 0);
        let cause = imre_exception_cause(error);
        assert!(!cause.is_null());
        assert_ne!(imre_exception_matches(cause, Kind::ValueError as u32), 0);
        imre_object_release(cause);
        imre_object_release(error);
    }
}

#[test]
fn only_unobserved_argument_tuples_are_reused() {
    let cache = ArgumentCache::default();
    // SAFETY: all argument vectors are empty. Retain the first tuple
    // across its call, exactly as C would with Py_INCREF.
    unsafe {
        let retained = with_arguments(&cache, std::ptr::null(), 0, |tuple| {
            tuple.retain();
            Owned::take(tuple)
        });
        let prior = with_arguments(&cache, std::ptr::null(), 0, |t| t.0);
        assert_ne!(prior, retained.as_py().0);
        assert_eq!(prior, with_arguments(&cache, std::ptr::null(), 0, |t| t.0));
    }
}
