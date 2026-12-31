//! Count or fail byte allocations without affecting other test threads.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_void};
use std::ptr;

use imre_runtime::Str;

thread_local! { static FAIL_AT: Cell<usize> = const { Cell::new(0) }; }

struct FailNth;

// SAFETY: successful allocations use System's layout and matching deallocator.
unsafe impl GlobalAlloc for FailNth {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if FAIL_AT
            .try_with(|n| {
                let remaining = n.get();
                n.set(remaining.saturating_sub(1));
                remaining == 1
            })
            .unwrap_or(false)
        {
            ptr::null_mut()
        } else {
            // SAFETY: the caller supplied a valid allocation layout.
            unsafe { System.alloc(layout) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: every non-null allocation came from System with this layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: FailNth = FailNth;

unsafe extern "C" {
    fn imre_py_bytes_from_string_and_size(data: *const c_char, size: isize) -> *const c_void;
    fn imre_py_decref(value: *const c_void);
    fn imre_record_error_init();
    fn imre_error_take() -> *const c_void;
    fn imre_exception_repr(value: *const c_void) -> *const c_void;
    fn imre_object_release(value: *const c_void);
    fn imre_str_release(value: *const c_void);
    fn imre_bytes_literal(data: *const u8, len: usize) -> *const c_void;
    fn imre_bytes_split_byte_iter(data: *const c_void, sep: u8) -> *const c_void;
    fn imre_split_field_next(cursor: *const c_void) -> usize;
    fn imre_bytes_release(field: *const c_void);
}

#[test]
fn consuming_short_fields_stops_allocating() {
    let lengths = [2, 31, 5, 32, 33, 64, 65, 201, 276, 511].repeat(20);
    let fields: Vec<_> = lengths.iter().map(|&len| vec![0xff; len]).collect();
    let data = fields.join(&0);

    // SAFETY: literal copies the live slice; cursor takes its own reference.
    // Each successful pull transfers a bytes reference. As in a Python loop,
    // keep that reference alive until after the next pull.
    unsafe {
        let source = imre_bytes_literal(data.as_ptr(), data.len());
        let cursor = imre_bytes_split_byte_iter(source, 0);
        imre_bytes_release(source);
        let mut previous = None;
        for (i, expected) in fields.iter().enumerate() {
            if i == fields.len() / 2 {
                FAIL_AT.set(usize::MAX);
            }
            let field = imre_split_field_next(cursor) as *const c_void;
            assert!(!field.is_null());
            let bytes = &*field.cast::<imre_runtime::Bytes>();
            assert_eq!(bytes.as_ref(), expected.as_slice());
            if let Some(old) = previous.replace(field) {
                imre_bytes_release(old);
            }
        }
        let allocations = usize::MAX - FAIL_AT.replace(0);
        imre_bytes_release(previous.unwrap());
        assert_eq!(imre_split_field_next(cursor), 0);
        imre_object_release(cursor);
        assert_eq!(allocations, 0);
    }
}

fn assert_memory_error() {
    // SAFETY: take transfers a rooted exception, and repr transfers its rooted string.
    unsafe {
        let error = imre_error_take();
        assert!(!error.is_null());
        let message = imre_exception_repr(error);
        assert!(!message.is_null());
        assert_eq!((&*message.cast::<Str>()).as_str(), "MemoryError()");
        imre_str_release(message);
        imre_object_release(error);
    }
}

#[test]
fn invalid_size_diagnostics_remain_catchable() {
    for size in [-1, isize::MAX] {
        for allocation in [1, 2] {
            // A fresh thread exercises both allocations even when a previous
            // diagnostic released storage that another string owner could reuse.
            std::thread::spawn(move || {
                // SAFETY: invalid lengths are diagnosed before the null source can be read.
                unsafe {
                    imre_record_error_init();
                    FAIL_AT.set(allocation);
                    let value = imre_py_bytes_from_string_and_size(ptr::null(), size);
                    assert_eq!(FAIL_AT.replace(0), 0);
                    assert!(value.is_null());
                    assert_memory_error();
                }
            })
            .join()
            .unwrap();
        }
    }
}

#[test]
fn payload_and_owner_failures_reach_the_caller() {
    let data = [42_u8; 257];
    // SAFETY: data stays readable; each returned exception, string, and C
    // object remains rooted until released exactly once with its matching API.
    unsafe {
        for allocation in [1, 2] {
            FAIL_AT.set(allocation);
            let value =
                imre_py_bytes_from_string_and_size(data.as_ptr().cast(), data.len() as isize);
            assert_eq!(FAIL_AT.replace(0), 0);
            assert!(value.is_null());
            assert_memory_error();

            let value =
                imre_py_bytes_from_string_and_size(data.as_ptr().cast(), data.len() as isize);
            assert!(!value.is_null());
            assert!(imre_error_take().is_null());
            imre_py_decref(value);
        }
    }
}

#[test]
fn held_errors_remain_independent_until_the_reserve_is_exhausted() {
    fn fail() -> *const c_void {
        // SAFETY: the readable source stays in place until the C constructor returns.
        unsafe {
            let data = [42_u8; 257];
            FAIL_AT.set(1);
            let value =
                imre_py_bytes_from_string_and_size(data.as_ptr().cast(), data.len() as isize);
            assert_eq!(FAIL_AT.replace(0), 0);
            assert!(value.is_null());
            let error = imre_error_take();
            assert!(!error.is_null());
            error
        }
    }

    // SAFETY: the generated entry point prepares the reserve before user code.
    unsafe { imre_record_error_init() };
    let mut held = [ptr::null(); 18];
    for index in 0..held.len() {
        held[index] = fail();
        if index < 17 {
            assert!(!held[..index].contains(&held[index]));
        }
    }
    assert_eq!(held[16], held[17]);
    // SAFETY: each take transfers one reference, including both last-resort aliases.
    unsafe {
        imre_object_release(held[3]);
        held[3] = fail();
        assert_ne!(held[3], held[16]);
        for error in held {
            imre_object_release(error);
        }
    }
}
