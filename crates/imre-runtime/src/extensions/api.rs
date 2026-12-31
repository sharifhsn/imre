//! Python.h operations supported by the rebuilt-extension ABI.
use crate::Word;

use super::handles::{Boxed, Owned};
use super::{Py, extensions_error};
use crate::objects::exceptions::imre_error_pending;
use crate::{Error, Int, Kind, imre_list_append, imre_list_set_index};
use num_bigint::BigInt;
use num_traits::ToPrimitive;
use std::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_ulonglong, c_void};

// These distinct immortal addresses allow ordinary C variables of type
// PyObject * to hold the supported PyExc_* exception classes.
#[repr(align(16))]
struct Token {
    _address: u8,
}
static EXCEPTIONS: [Token; 5] = [const { Token { _address: 0 } }; 5];
const CLASSES: [Kind; 5] = [
    Kind::ValueError,
    Kind::RuntimeError,
    Kind::TypeError,
    Kind::SystemError,
    Kind::BufferError,
];

impl Py {
    pub(super) unsafe fn type_name(self) -> &'static str {
        // SAFETY: the caller roots the argument.
        match unsafe { self.boxed() } {
            Some(Boxed::Module(_)) => "module",
            Some(Boxed::Tuple(_)) => "tuple",
            Some(Boxed::IntCallback(_)) => "function",
            _ if let Some(object) = self.numeric() => {
                use crate::objects::numeric::{self, NumericKind};
                // SAFETY: caller roots this numeric handle.
                match numeric::kind(unsafe { &*object }) {
                    Some(NumericKind::Array) => "array.array",
                    Some(NumericKind::FloatView | NumericKind::ByteView) => "memoryview",
                    None => unreachable!("invalid numeric object"),
                }
            }
            _ if self.bytes().is_some() => "bytes",
            _ if self.text().is_some() => "str",
            _ if self.list().is_some() => "list",
            _ if self.int_word().is_some() => "int",
            _ if self == Py::NONE => "NoneType",
            _ => "type",
        }
    }

    pub(super) fn exception_kind(self) -> Option<Kind> {
        let offset = self.0.addr().wrapping_sub(EXCEPTIONS.as_ptr().addr());
        if offset < size_of_val(&EXCEPTIONS) && offset.is_multiple_of(size_of::<Token>()) {
            Some(CLASSES[offset / size_of::<Token>()])
        } else {
            None
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_exception_class(kind: c_int) -> Py {
    let index = CLASSES
        .iter()
        .position(|value| *value as c_int == kind)
        .unwrap_or(3);
    Py(std::ptr::from_ref(&EXCEPTIONS[index]).cast_mut().cast())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_set_error(class: Py, message: *const c_char) {
    // SAFETY: PyErr_SetString accepts a NUL-terminated string valid for the call.
    let message = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    extensions_error(
        class.exception_kind().unwrap_or(Kind::SystemError),
        message.as_ref(),
        (),
    );
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_c_string_is_utf8(s: *const c_char) -> c_int {
    // SAFETY: each non-null %s argument points to a C string valid for the call.
    c_int::from(!s.is_null() && unsafe { CStr::from_ptr(s) }.to_str().is_ok())
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_none() -> Py {
    Py::NONE
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_err_no_memory() -> Py {
    Error::memory_error().returning(Py::NULL)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_incref(value: Py) {
    // SAFETY: the extension roots a borrowed value, or supplies NULL for XINCREF.
    unsafe { value.retain() };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_decref(value: Py) {
    // SAFETY: the extension transfers ownership, or supplies NULL for XDECREF.
    unsafe { value.release() };
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_long_from_unsigned_long(value: c_ulong) -> Py {
    Owned::integer(Int::from_usize(value as usize)).into_py()
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_long_from_unsigned_long_long(value: c_ulonglong) -> Py {
    Owned::integer(crate::prefix_words::scalar(value)).into_py()
}

#[unsafe(no_mangle)]
extern "C" fn imre_py_long_from_long(value: c_long) -> Py {
    Owned::integer(Int::new(BigInt::from(value))).into_py()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_bytes_from_string_and_size(data: *const c_char, size: isize) -> Py {
    let Ok(size) = usize::try_from(size) else {
        return Error::return_static_message(
            Kind::SystemError,
            "Negative size passed to PyBytes_FromStringAndSize",
            Py::NULL,
        );
    };
    if size > crate::MAX_BYTES_LEN {
        return Error::return_static_message(
            Kind::OverflowError,
            "byte string is too large",
            Py::NULL,
        );
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size + 1).is_err() {
        return Error::memory_error().returning(Py::NULL);
    }
    if data.is_null() {
        // C permits unspecified contents here. Do not expose uninitialized Rust memory.
        bytes.resize(size, 0);
    } else {
        // SAFETY: C supplies a readable buffer of size bytes, with no termination requirement.
        bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) });
    }
    Owned::try_bytes(bytes)
        .map_or_else(|| Error::memory_error().returning(Py::NULL), Owned::into_py)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_items(args: Py, count: usize) -> *const Py {
    // SAFETY: an extension must pass a rooted argument tuple.
    if let Some(Boxed::Tuple(values)) = unsafe { args.boxed() } {
        let values = values.as_slice();
        if values.len() == count {
            // The tuple is immutable as long
            // as the caller roots it, including across converter reentry.
            return values.as_ptr();
        }
        return extensions_error(
            Kind::TypeError,
            format!("expected {count} arguments, received {}", values.len()),
            std::ptr::null(),
        );
    }
    extensions_error(
        Kind::SystemError,
        "PyArg_ParseTuple requires an argument tuple",
        std::ptr::null(),
    )
}

// Older SDK archives check arity and then fetch each argument separately.
#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_count(args: Py, count: usize) -> c_int {
    // SAFETY: same rooted-tuple contract as imre_py_parse_items.
    let items = unsafe { imre_py_parse_items(args, count) };
    (!items.is_null()).into()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_tuple_item(args: Py, index: Word) -> Py {
    let index = crate::usize_of(index);
    // SAFETY: Python.h's format parser holds its argument tuple during this read.
    if let Some(Boxed::Tuple(values)) = unsafe { args.boxed() }
        && let Some(value) = values.as_slice().get(index)
    {
        return *value;
    }
    extensions_error(
        Kind::IndexError,
        "argument tuple index out of range",
        Py::NULL,
    )
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_unsigned_long(value: Py, out: *mut c_ulong) -> c_int {
    let Some(word) = value.int_word() else {
        return extensions_error(Kind::TypeError, "an integer is required", 0);
    };
    // SAFETY: the C argument tuple roots the exact native integer.
    let value = unsafe { Int::borrow(word) };
    let masked = if let Some(small) = value.as_small() {
        small as c_ulong
    } else {
        // Python's k unit masks modulo the host's unsigned long width, including
        // negative and arbitrarily wide inputs.
        (&*value.big() & BigInt::from(c_ulong::MAX))
            .to_u64()
            .unwrap() as c_ulong
    };
    // SAFETY: the caller passed a writable unsigned long for this format unit.
    unsafe { out.write(masked) };
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_bytes(
    value: Py,
    data: *mut *const c_char,
    length: *mut isize,
) -> c_int {
    let Some(bytes) = value.bytes() else {
        return extensions_error(
            Kind::TypeError,
            "a read-only bytes-like object is required",
            0,
        );
    };
    // SAFETY: Python.h's argument tuple roots immutable bytes until the C
    // method returns; y# promises two writable out-pointers of these types.
    unsafe {
        let bytes = &*bytes;
        data.write(bytes.c_span().cast());
        length.write(bytes.len() as isize);
    }
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_unsigned_long_at(
    args: Py,
    index: usize,
    out: *mut c_ulong,
) -> c_int {
    // SAFETY: Python.h verified the arity and the tuple roots this operand.
    unsafe { imre_py_parse_unsigned_long(imre_py_tuple_item(args, index), out) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_parse_bytes_at(
    args: Py,
    index: usize,
    data: *mut *const c_char,
    length: *mut isize,
) -> c_int {
    // SAFETY: Python.h verified the arity and the tuple roots this operand.
    unsafe { imre_py_parse_bytes(imre_py_tuple_item(args, index), data, length) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_unicode_as_utf8_and_size(
    value: Py,
    size: *mut isize,
) -> *const c_char {
    let error = if let Some(text) = value.text() {
        // SAFETY: C holds the native string alive, including any view we attach.
        let owner = std::mem::ManuallyDrop::new(unsafe { crate::StrOwner::from_raw(text) });
        if let Ok(data) = owner.terminated_utf8() {
            if !size.is_null() {
                // SAFETY: a non-null size points to a writable Py_ssize_t.
                unsafe { size.write(owner.len() as isize) };
            }
            return data.cast();
        }
        Error::memory_error()
    } else {
        Error::new(Kind::TypeError, "bad argument type for built-in operation")
    };
    if !size.is_null() {
        // SAFETY: the same size slot also reports failure.
        unsafe { size.write(-1) };
    }
    error.returning(std::ptr::null())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_bytes_as_string_and_size(
    value: Py,
    data: *mut *mut c_char,
    length: *mut isize,
) -> c_int {
    if data.is_null() {
        return extensions_error(
            Kind::SystemError,
            "PyBytes_AsStringAndSize requires a data output pointer",
            -1,
        );
    }
    let Some(root) = value.bytes() else {
        // SAFETY: the caller roots the argument.
        let name = unsafe { value.type_name() };
        return extensions_error(Kind::TypeError, format!("expected bytes, {name} found"), -1);
    };
    // SAFETY: the caller holds the bytes handle throughout.
    let owner = unsafe { &*root };
    if length.is_null() && owner.contains(&0) {
        return extensions_error(Kind::ValueError, "embedded null byte", -1);
    }
    // SAFETY: this same handle roots the returned C buffer.
    let Ok(pointer) = owner.c_buffer() else {
        return Error::memory_error().returning(-1);
    };
    // SAFETY: C supplies writable output pointers, with an optional length.
    unsafe {
        data.write(pointer.cast());
        if !length.is_null() {
            length.write(owner.len() as isize);
        }
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_list_size(value: Py) -> isize {
    let Some(list) = value.list() else {
        return extensions_error(Kind::TypeError, "expected list[int]", -1);
    };
    // SAFETY: the extension roots the list for this nonreentrant scalar read.
    unsafe { (*list).0.with(|items| items.len() as isize) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_list_get_item(value: Py, index: isize) -> Py {
    let Some(list) = value.list() else {
        return extensions_error(Kind::TypeError, "expected list[int]", Py::NULL);
    };
    // SAFETY: no storage reference escapes this access. An integer handle is
    // borrowed from the actual slot until the list or that element is replaced.
    let word = unsafe {
        (*list)
            .0
            .with(|items| items.get(index as usize).map(|item| item.0))
    };
    let Some(word) = word else {
        return Error::index().returning(Py::NULL);
    };
    if word & 3 != 2 {
        return Py::integer(word);
    }
    // PyList_GetItem borrows. Keep the owner in the actual list slot so
    // the same handle is returned on a second read, even after XINCREF.
    // SAFETY: the read above ended, the extension owns the current thread
    // and the conversion cannot run Python or change the list length.
    unsafe {
        (*list).0.with_slots_mut(|items| {
            let item = &mut items[index as usize];
            super::handles::prepare_integer(item);
            Py::integer(item.0)
        })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_list_set_item(value: Py, index: isize, item: Py) -> c_int {
    // SAFETY: PyList_SetItem steals one item reference, including on failure.
    let item = unsafe { Owned::take(item) };
    let (Some(list), Some(word)) = (value.list(), item.as_py().int_word()) else {
        return extensions_error(Kind::TypeError, "Imre list[int] requires an int", -1);
    };
    // SAFETY: value roots the list, item roots the integer, and the runtime
    // acquires it before replacing and releasing the previous element.
    if unsafe { imre_list_set_index(list, index as Word, word) } == 0 {
        -1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_list_append(value: Py, item: Py) -> c_int {
    let (Some(list), Some(word)) = (value.list(), item.int_word()) else {
        return extensions_error(Kind::TypeError, "Imre list[int] requires an int", -1);
    };
    // SAFETY: the extension roots both inputs. Append independently owns the item.
    if unsafe { imre_list_append(list, word) } == 0 {
        -1
    } else {
        0
    }
}

#[repr(C)]
struct IntCallback {
    invoke: unsafe extern "C" fn(*const c_void, Word) -> Word,
    context: *const c_void,
}

#[unsafe(no_mangle)]
unsafe extern "C" fn imre_py_call_one_arg(callable: Py, argument: Py) -> Py {
    // SAFETY: both C arguments are initially rooted. Take independent owners
    // because a callback can clear C's globals or replace its argument's list slot.
    let (callable_owner, argument_owner) = unsafe {
        callable.retain();
        argument.retain();
        (Owned::take(callable), Owned::take(argument))
    };
    // SAFETY: the independent owner roots the record during inspection.
    let Some(Boxed::IntCallback(record)) = (unsafe { callable_owner.as_py().boxed() }) else {
        return extensions_error(
            Kind::TypeError,
            "expected a callable with signature (int) -> int",
            Py::NULL,
        );
    };
    let Some(word) = argument_owner.as_py().int_word() else {
        return extensions_error(Kind::TypeError, "callback requires an int", Py::NULL);
    };
    // SAFETY: LLVM emits the immutable two-word payload for Callable[[int], int].
    // No mutable storage access spans the call, and both frame owners live through it.
    let output = unsafe {
        let record = &*record.cast::<IntCallback>();
        (record.invoke)(record.context, word)
    };
    if imre_error_pending() != 0 {
        Py::NULL
    } else {
        Owned::integer(Int(output)).into_py()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::{ArgumentCache, with_arguments};
    use std::ptr;

    #[test]
    fn borrowed_positive_i64_handles_remain_valid_after_an_owned_copy() {
        for n in [1_i64 << 62, (1_i64 << 62) + 3, i64::MAX] {
            let native = crate::prefix_words::scalar(n);
            let list = crate::ListOwner::new(crate::List::new(vec![native]));
            let py = Py::bits(crate::ListOwner::as_ptr(&list) as usize | 4);
            // SAFETY: the list roots the first borrow during retention and
            // the acquired reference outlives both the list and second read.
            unsafe {
                let first = imre_py_list_get_item(py, 0);
                first.retain();
                let owned = Owned::take(first);
                assert!(imre_py_list_get_item(py, 0) == first);
                drop(list);
                let word = owned.as_py().int_word().unwrap();
                assert_eq!(Int::borrow(word).to_i64(), Some(n));
                let created = Owned::take(imre_py_long_from_unsigned_long_long(n as u64));
                let word = created.as_py().int_word().unwrap();
                assert_eq!(Int::borrow(word).to_i64(), Some(n));
            }
        }
    }

    #[test]
    fn an_empty_y_hash_argument_has_a_valid_c_address() {
        let bytes = crate::BytesOwner::new(Vec::new());
        let value = Py::bits(bytes.as_ptr() as usize | 2);
        let (mut data, mut length) = (ptr::null(), -1);
        // SAFETY: bytes roots value. Both outputs are writable.
        let ok = unsafe { imre_py_parse_bytes(value, &mut data, &mut length) };
        assert_eq!((ok, length), (1, 0));
        assert_eq!(data, bytes.c_buffer().unwrap().cast_const().cast());
    }

    #[test]
    fn both_imre1_parsers_read_a_native_span_after_c_retains_the_tuple() {
        let bytes = Owned::try_bytes(b"\0a\xff".to_vec()).unwrap();
        // SAFETY: the handle owns the native bytes.
        let expected = unsafe { &*bytes.as_py().bytes().unwrap() }.as_ptr().cast();
        // SAFETY: bytes roots the argument. Transfer an extra C tuple
        // reference out of the call, then drop the caller's only root.
        let retained = unsafe {
            with_arguments(&ArgumentCache::default(), &bytes.as_py(), 1, |tuple| {
                tuple.retain();
                Owned::take(tuple)
            })
        };
        drop(bytes);
        let args = retained.as_py();

        // SAFETY: retained roots the tuple and item. All outputs are writable.
        unsafe {
            let (mut indexed, mut n) = (ptr::null(), 0);
            assert_eq!(imre_py_parse_bytes_at(args, 0, &mut indexed, &mut n), 1);
            assert_eq!((indexed, n), (expected, 3));

            let object = imre_py_tuple_item(args, 0);
            let (mut parsed, mut n) = (ptr::null(), 0);
            assert_eq!(imre_py_parse_bytes(object, &mut parsed, &mut n), 1);
            assert_eq!((parsed, n), (expected, 3));
            assert_eq!(
                std::slice::from_raw_parts(parsed.cast::<u8>(), 3),
                b"\0a\xff"
            );
        }
    }
}
