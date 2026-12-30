//! Direct, C-contiguous buffer exports. Each successful acquisition owns
//! one reference in Py_buffer.obj, independently of the argument tuple.

use super::{Py, extensions_error};
use crate::Kind;
use crate::objects::numeric::{self, Export, NumericKind};
use std::ffi::{c_char, c_int, c_void};
use std::ptr;

// Matches Py_buffer in Python.h. Consumers must treat the metadata as read-only.
#[repr(C)]
struct Buffer {
    buf: *mut c_void,
    obj: Py,
    len: isize,
    itemsize: isize,
    readonly: c_int,
    ndim: c_int,
    format: *const c_char,
    shape: *const isize,
    strides: *const isize,
    suboffsets: *const isize,
    internal: *mut c_void,
}

const WRITABLE: c_int = 1;
const FORMAT: c_int = 4;
const ND: c_int = 8;
const STRIDES: c_int = 16 | ND;
const C_CONTIGUOUS: c_int = 32 | STRIDES;

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_object_get_buffer(obj: Py, out: *mut Buffer, flags: c_int) -> c_int {
    if out.is_null() {
        return extensions_error(Kind::BufferError, "missing Py_buffer", -1);
    }
    // SAFETY: C provides a writable output slot, possibly uninitialized.
    unsafe { (&raw mut (*out).obj).write(Py::NULL) };
    if !matches!(
        flags & !(FORMAT | WRITABLE),
        0 | ND | STRIDES | C_CONTIGUOUS
    ) {
        return extensions_error(
            Kind::BufferError,
            "unsupported PyObject_GetBuffer flags",
            -1,
        );
    }
    let (export, readonly) = if let Some(bytes) = obj.bytes() {
        if flags & WRITABLE != 0 {
            return extensions_error(Kind::BufferError, "Object is not writable.", -1);
        }
        // SAFETY: the caller roots obj. Shape and stride point to fields
        // in the output slot itself, initialized before return.
        unsafe {
            let bytes = &*bytes;
            (
                Export {
                    buf: bytes.c_span().cast_mut().cast(),
                    len: bytes.len() as isize,
                    itemsize: 1,
                    format: c"B",
                    ndim: 1,
                    shape: &raw const (*out).len,
                    strides: &raw const (*out).itemsize,
                },
                true,
            )
        }
    } else if let Some(object) = obj.numeric() {
        // SAFETY: C roots the exact native numeric object.
        let owner = unsafe { &*object };
        if flags & (FORMAT | ND) == FORMAT
            && !matches!(numeric::kind(owner), Some(NumericKind::Array))
        {
            return extensions_error(
                Kind::BufferError,
                "memoryview: cannot cast to unsigned bytes if the format flag is present",
                -1,
            );
        }
        (numeric::export(owner), false)
    } else {
        // SAFETY: C holds the object for this call.
        let name = unsafe { obj.type_name() };
        return extensions_error(
            Kind::TypeError,
            format!("a bytes-like object is required, not '{name}'"),
            -1,
        );
    };
    // SAFETY: the extra reference pins the payload and immutable numeric
    // metadata until PyBuffer_Release. out is the caller's writable slot.
    unsafe {
        obj.retain();
        out.write(Buffer {
            buf: export.buf,
            obj,
            len: export.len,
            itemsize: export.itemsize,
            readonly: readonly.into(),
            ndim: if flags & ND != 0 { export.ndim } else { 1 },
            format: if flags & FORMAT != 0 {
                export.format.as_ptr()
            } else {
                ptr::null()
            },
            shape: if flags & ND != 0 {
                export.shape
            } else {
                ptr::null()
            },
            strides: if flags & STRIDES == STRIDES {
                export.strides
            } else {
                ptr::null()
            },
            suboffsets: ptr::null(),
            internal: ptr::null_mut(),
        });
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_buffer_release(view: *mut Buffer) {
    // SAFETY: C supplies a view whose obj owns a reference or is NULL.
    // After a failed acquisition, only obj is guaranteed initialized.
    unsafe { (&raw mut (*view).obj).replace(Py::NULL).release() }
}

#[cfg(test)]
#[test]
fn indirect_request_fails_and_a_subsequent_bytes_export_pins_the_original() {
    use super::Owned;
    use crate::objects::{
        exceptions::{imre_error_take, imre_exception_matches},
        imre_object_release,
    };

    let data = Owned::try_bytes(b"a\0b".to_vec()).unwrap();
    let mut slot = std::mem::MaybeUninit::<Buffer>::uninit();
    let p = slot.as_mut_ptr();

    // SAFETY: p is a stationary, writable slot. A failed request initializes
    // obj. A successful one initializes every field and pins the payload.
    unsafe {
        (&raw mut (*p).obj).write(Py::NONE);
        assert_eq!(
            imre_py_object_get_buffer(data.as_py(), p, 0x100 | STRIDES),
            -1
        );
        assert!((*p).obj == Py::NULL);
        imre_py_buffer_release(p);
        let err = imre_error_take();
        assert_ne!(imre_exception_matches(err, Kind::BufferError as u32), 0);
        imre_object_release(err);

        let flags = C_CONTIGUOUS | FORMAT;
        assert_eq!(imre_py_object_get_buffer(data.as_py(), p, flags), 0);
        let original = &*data.as_py().bytes().unwrap();
        assert_eq!((*p).buf.cast_const(), original.as_ptr().cast());
        drop(data);
        assert_eq!(
            ((*p).len, *(*p).shape, *(*p).strides, (*p).readonly),
            (3, 3, 1, 1)
        );
        assert_eq!(
            std::slice::from_raw_parts((*p).buf.cast::<u8>(), 3),
            b"a\0b"
        );
        imre_py_buffer_release(p);
        assert!((*p).obj == Py::NULL);
    }
}

#[test]
fn empty_bytes_export_has_a_real_address() {
    use crate::BytesOwner;

    let owner = BytesOwner::new(Vec::new());
    let bytes = Py::bits(BytesOwner::as_ptr(&owner) as usize | 2);
    let mut slot = std::mem::MaybeUninit::uninit();
    let out = slot.as_mut_ptr();
    // SAFETY: owner roots bytes. Successful acquisition initializes the slot.
    unsafe {
        assert_eq!(imre_py_object_get_buffer(bytes, out, 0), 0);
        assert_eq!((*out).len, 0);
        assert!(!(*out).buf.is_null());
        assert_ne!(
            (*out).buf,
            std::ptr::NonNull::<u8>::dangling().as_ptr().cast()
        );
        imre_py_buffer_release(out);
    }
}
