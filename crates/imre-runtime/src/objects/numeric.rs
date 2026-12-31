//! Contiguous native float arrays and full-buffer casts. After construction
//! the payload never moves. A cast owns the data directly, so dropping
//! intermediate views is harmless and long cast chains drop in constant space.

use super::{Object, Storage, bytes, exceptions::finish, finish_object, object};
use crate::{Bytes, BytesOwner, Error, Int, Kind, List, Shared, Str, fail};
use smallvec::{SmallVec, smallvec};
use std::cell::{Cell, UnsafeCell};
use std::ffi::{CStr, c_int, c_void};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Byte,
    Float,
    Double,
}

impl Format {
    fn parse(name: &str) -> Result<Self, Error> {
        match name {
            "B" => Ok(Self::Byte),
            "f" => Ok(Self::Float),
            "d" => Ok(Self::Double),
            _ => Err(Error::new(
                Kind::ValueError,
                "expected native format B, f or d",
            )),
        }
    }

    fn code(self) -> &'static CStr {
        match self {
            Self::Byte => c"B",
            Self::Float => c"f",
            Self::Double => c"d",
        }
    }

    fn itemsize(self) -> isize {
        match self {
            Self::Byte => 1,
            Self::Float => size_of::<f32>() as isize,
            Self::Double => size_of::<f64>() as isize,
        }
    }
}

/// Both Python reads and C exports access the floats through cells. Retained
/// C pointers are valid during reentrant calls on the owning thread.
enum Data {
    Float(Vec<Cell<f32>>),
    Double(Vec<Cell<f64>>),
}

fn cells<T>(words: &[usize], convert: impl Fn(f64) -> T) -> Result<Vec<Cell<T>>, Error> {
    let mut data = Vec::new();
    // Give C a real, aligned address even for a zero-byte memcpy.
    data.try_reserve_exact(words.len().max(1))
        .map_err(|_| Error::memory_error())?;
    data.extend(
        words
            .iter()
            .map(|bits| Cell::new(convert(f64::from_bits(*bits as u64)))),
    );
    Ok(data)
}

// Cell<T> has the representation of UnsafeCell<T>. Start from the entire
// allocation to preserve provenance across all elements, including the last.
fn cell_buffer<T>(cells: &[Cell<T>]) -> *mut c_void {
    UnsafeCell::<T>::raw_get(cells.as_ptr().cast()).cast()
}

impl Data {
    fn format(&self) -> Format {
        match self {
            Self::Float(_) => Format::Float,
            Self::Double(_) => Format::Double,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Float(data) => data.len(),
            Self::Double(data) => data.len(),
        }
    }

    fn nbytes(&self) -> isize {
        // A Vec allocation fits in isize::MAX bytes.
        self.len() as isize * self.format().itemsize()
    }

    fn ptr(&self) -> *mut c_void {
        match self {
            Self::Float(data) => cell_buffer(data),
            Self::Double(data) => cell_buffer(data),
        }
    }

    fn get(&self, at: &Int) -> Result<f64, Error> {
        let i = crate::normalized_index(crate::list_subscript_index(at)?, self.len())
            .ok_or_else(|| Error::new(Kind::IndexError, "array index out of range"))?;
        Ok(match self {
            Self::Float(data) => f64::from(data[i].get()),
            Self::Double(data) => data[i].get(),
        })
    }

    fn snapshot(&self) -> Result<BytesOwner, Error> {
        // SAFETY: the pointer covers initialized native floats (no padding)
        // and is non-null also for empty arrays. No calls to Python or C can
        // intervene during this single-threaded copy.
        let raw = unsafe { std::slice::from_raw_parts(self.ptr().cast(), self.nbytes() as usize) };
        bytes::try_copied_bytes(raw)
    }
}

/// Metadata lives in a separate immutable Shared allocation. An exported
/// Py_buffer keeps the Object, and thus this metadata and the payload, alive.
pub(super) struct View {
    data: Shared<Data>,
    format: Format,
    // Shape followed by byte strides. Ranks 0, 1 and 2 need no allocation.
    layout: SmallVec<[isize; 4]>,
}

fn contiguous_layout(
    shape: &[Int],
    itemsize: isize,
    nbytes: isize,
) -> Result<SmallVec<[isize; 4]>, Error> {
    let mut layout = SmallVec::new();
    layout
        .try_reserve_exact(2 * shape.len())
        .map_err(|_| Error::memory_error())?;
    let mut size = itemsize;
    for dim in shape {
        let d = crate::signed_index(dim).ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
        if d <= 0 {
            return Err(Error::new(
                Kind::ValueError,
                "memoryview.cast(): elements of shape must be integers > 0",
            ));
        }
        size = size.checked_mul(d).ok_or_else(|| {
            Error::new(
                Kind::ValueError,
                "memoryview.cast(): product(shape) > SSIZE_MAX",
            )
        })?;
        layout.push(d);
    }
    if size != nbytes {
        return Err(Error::new(
            Kind::TypeError,
            "memoryview: product(shape) * itemsize != buffer size",
        ));
    }
    // The exact product is known and each dimension is positive.
    for i in 0..shape.len() {
        size /= layout[i];
        layout.push(size);
    }
    Ok(layout)
}

impl View {
    fn array(format: Format, words: &[usize]) -> Result<Self, Error> {
        let data = match format {
            Format::Float => Data::Float(cells(words, |x| x as f32)?),
            Format::Double => Data::Double(cells(words, |x| x)?),
            Format::Byte => {
                return Err(Error::new(
                    Kind::ValueError,
                    "expected array typecode f or d",
                ));
            }
        };
        Ok(Self {
            layout: smallvec![data.len() as isize, format.itemsize()],
            data: Shared::try_new(data).map_err(|_| Error::memory_error())?,
            format,
        })
    }

    fn rank(&self) -> usize {
        self.layout.len() / 2
    }

    fn len(&self) -> Result<usize, Error> {
        self.layout
            .first()
            .map(|n| *n as usize)
            .ok_or_else(|| Error::new(Kind::TypeError, "0-dim memory has no length"))
    }

    fn cast(&self, format: Format, shape: Option<&[Int]>) -> Result<Self, Error> {
        let rank = shape.map_or(1, <[Int]>::len);
        let nbytes = self.data.nbytes();
        if shape.is_some() && nbytes == 0 {
            return Err(Error::new(
                Kind::TypeError,
                "memoryview: cannot cast view with zeros in shape or strides",
            ));
        }
        if rank > 64 {
            return Err(Error::new(
                Kind::ValueError,
                "memoryview: number of dimensions must not exceed 64",
            ));
        }
        if rank != 1 && self.rank() != 1 {
            return Err(Error::new(
                Kind::TypeError,
                "memoryview: cast must be 1D -> ND or ND -> 1D",
            ));
        }
        if format != Format::Byte {
            if self.format != Format::Byte {
                return Err(Error::new(
                    Kind::TypeError,
                    "memoryview: cannot cast between two non-byte formats",
                ));
            }
            // Never expose a C float* into double storage (or vice versa).
            if format != self.data.format() {
                return Err(Error::new(
                    Kind::TypeError,
                    "numeric casts must preserve the array's element type",
                ));
            }
        }
        let width = format.itemsize();
        let layout = match shape {
            Some(dims) => contiguous_layout(dims, width, nbytes)?,
            None => smallvec![nbytes / width, width],
        };
        Ok(Self {
            data: self.data.clone(),
            format,
            layout,
        })
    }

    fn share(self) -> Result<Shared<Self>, Error> {
        Shared::try_new(self).map_err(|_| Error::memory_error())
    }
}

impl Storage {
    fn numeric(&self) -> &Shared<View> {
        let (Self::FloatArray(view) | Self::MemoryView(view)) = self else {
            fail("SystemError", "expected a numeric buffer");
        };
        view
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumericKind {
    Array,
    FloatView,
    ByteView,
}

pub(crate) fn kind(object: &Object) -> Option<NumericKind> {
    // SAFETY: only copy the discriminator during this nonreentrant read.
    unsafe {
        object.0.with(|s| match s {
            Storage::FloatArray(_) => Some(NumericKind::Array),
            Storage::MemoryView(view) if view.format == Format::Byte => Some(NumericKind::ByteView),
            Storage::MemoryView(_) => Some(NumericKind::FloatView),
            _ => None,
        })
    }
}

/// Pointers are valid while the caller retains the exporting Object. C may
/// write initialized bytes to the payload. Shape and strides are read-only.
pub(crate) struct Export {
    pub(crate) buf: *mut c_void,
    pub(crate) len: isize,
    pub(crate) itemsize: isize,
    pub(crate) format: &'static CStr,
    pub(crate) ndim: c_int,
    pub(crate) shape: *const isize,
    pub(crate) strides: *const isize,
}

#[inline]
pub(crate) fn export(object: &Object) -> Export {
    // SAFETY: no callbacks or writes during this read. The caller roots the
    // exporter. None of these pointers refer to the Object's storage cell.
    unsafe { object.0.with(|s| s.numeric().export()) }
}

impl View {
    #[inline]
    fn export(&self) -> Export {
        let (shape, strides) = if self.rank() == 0 {
            (std::ptr::null(), std::ptr::null())
        } else {
            (self.layout.as_ptr(), self.layout[self.rank()..].as_ptr())
        };
        Export {
            buf: self.data.ptr(),
            len: self.data.nbytes(),
            itemsize: self.format.itemsize(),
            format: self.format.code(),
            ndim: self.rank() as c_int,
            shape,
            strides,
        }
    }
}

/// # Safety
/// Root the typecode string and a concrete sequence of floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_array_new(
    format: *const Str,
    values: *const Object,
) -> *const Object {
    // SAFETY: copying exact float words cannot reenter the sequence.
    let result = unsafe {
        object(values)
            .0
            .with(|s| View::array(Format::parse(&*format)?, &s.sequence()?.values))
    };
    finish_object(result.and_then(View::share).map(Storage::FloatArray))
}

/// # Safety
/// Root a numeric array or view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_memoryview_new(array: *const Object) -> *const Object {
    // SAFETY: acquire a descriptor handle during this nonreentrant read.
    let view = unsafe { object(array).0.with(|s| s.numeric().clone()) };
    finish_object(Ok(Storage::MemoryView(view)))
}

/// # Safety
/// Root the source view, format string and (if non-null) list of exact integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_memoryview_cast(
    source: *const Object,
    format: *const Str,
    shape: *const List,
) -> *const Object {
    // SAFETY: neither read can reenter or borrow the other's storage.
    let result = unsafe {
        object(source).0.with(|s| {
            let format = Format::parse(&*format)?;
            match shape.as_ref() {
                Some(dims) => dims.0.with(|dims| s.numeric().cast(format, Some(dims))),
                None => s.numeric().cast(format, None),
            }
        })
    };
    finish_object(result.and_then(View::share).map(Storage::MemoryView))
}

/// # Safety
/// Root the array or view until the read completes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_numeric_len(source: *const Object) -> usize {
    // SAFETY: reading the first dimension cannot reenter the Object.
    let length = unsafe { object(source).0.with(|s| s.numeric().len()) };
    finish(length.map(|n| Int::from_usize(n).into_raw()), 0)
}

/// # Safety
/// Root the float array and tagged integer index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_float_array_get(source: *const Object, at: usize) -> f64 {
    // SAFETY: the index is exact. Copying a cell cannot reenter the Object.
    let result = unsafe {
        object(source)
            .0
            .with(|s| s.numeric().data.get(&Int::borrow(at)))
    };
    finish(result, 0.0)
}

/// # Safety
/// Root the array or view until its data is copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_numeric_tobytes(source: *const Object) -> *const Bytes {
    // SAFETY: the copy neither calls Python nor keeps a reference into the data.
    let result = unsafe { object(source).0.with(|s| s.numeric().data.snapshot()) };
    finish(result.map(BytesOwner::into_raw), std::ptr::null())
}
