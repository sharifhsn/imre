//! `_imre_tensor`: dense row-major float32 matrices for compiled Python.
//!
//! The compiler lowers each `_imre_tensor` call (stub:
//! `imre-compiler/src/analysis/_imre_tensor.pyi`) to one of these functions.
//! A tensor is an ordinary runtime object (`Storage::Tensor`), so compiled
//! code holds, passes, returns and drops it like any other native handle.

use crate::Word;

use super::exceptions::{Error, Kind, Result, finish};
use super::{Bytes, Object, Storage, StorageCell, object};
use crate::{Int, ObjectOwner};

pub(crate) struct Tensor {
    rows: usize,
    cols: usize,
    data: Vec<f32>,
}

impl Tensor {
    fn new(rows: usize, cols: usize) -> Result<Self> {
        let len = rows
            .checked_mul(cols)
            .ok_or_else(|| Error::new(Kind::ValueError, "tensor shape is too large"))?;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| Error::allocation())?;
        data.resize(len, 0.0);
        Ok(Self { rows, cols, data })
    }

    fn index(&self, row: usize, col: usize) -> Result<usize> {
        if row < self.rows && col < self.cols {
            Ok(row * self.cols + col)
        } else {
            Err(Error::new(Kind::IndexError, "tensor index out of range"))
        }
    }
}

fn handle(tensor: Tensor) -> Result<*const Object> {
    ObjectOwner::try_new(Object(StorageCell::new(Storage::Tensor(Box::new(tensor)))))
        .map(ObjectOwner::into_raw)
        .map_err(|_| Error::allocation())
}

/// A tagged Python int as a non-negative size or index.
fn size(raw: Word, what: &str) -> Result<usize> {
    // SAFETY: the compiler passes a live tagged int word.
    let value = unsafe { Int::borrow(raw) }.to_i64();
    value.and_then(|v| usize::try_from(v).ok()).ok_or_else(|| {
        Error::new(
            Kind::ValueError,
            format!("tensor {what} must be a non-negative int"),
        )
    })
}

fn int(value: usize) -> Word {
    Int::from(value as i64).into_raw()
}

/// Read one tensor without reentering Python code.
unsafe fn read<R>(pointer: *const Object, f: impl FnOnce(&Tensor) -> R) -> R {
    // SAFETY: the caller roots the object; tensor kernels never reenter.
    unsafe {
        object(pointer).0.with(|storage| match storage {
            Storage::Tensor(tensor) => f(tensor),
            _ => unreachable!("checked tensor receiver"),
        })
    }
}

/// # Safety
/// The caller passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_zeros(rows: Word, cols: Word) -> *const Object {
    let result = (|| handle(Tensor::new(size(rows, "rows")?, size(cols, "cols")?)?))();
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots the bytes and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_from_bytes(
    data: *const Bytes,
    rows: Word,
    cols: Word,
) -> *const Object {
    let result = (|| {
        let mut tensor = Tensor::new(size(rows, "rows")?, size(cols, "cols")?)?;
        // SAFETY: the caller roots the bytes for this call.
        let bytes = unsafe { &*data };
        if bytes.len() != tensor.data.len() * 4 {
            return Err(Error::new(
                Kind::ValueError,
                format!(
                    "from_bytes needs {} bytes for a {}x{} float32 tensor, got {}",
                    tensor.data.len() * 4,
                    tensor.rows,
                    tensor.cols,
                    bytes.len()
                ),
            ));
        }
        for (value, chunk) in tensor.data.iter_mut().zip(bytes.chunks_exact(4)) {
            *value = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        handle(tensor)
    })();
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots the tensor and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_get(t: *const Object, row: Word, col: Word) -> f64 {
    let result = (|| {
        let (row, col) = (size(row, "row")?, size(col, "col")?);
        // SAFETY: rooted by the caller.
        unsafe {
            read(t, |tensor| {
                tensor.index(row, col).map(|i| f64::from(tensor.data[i]))
            })
        }
    })();
    finish(result, 0.0)
}

/// # Safety
/// The caller roots the tensor and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_set(t: *const Object, row: Word, col: Word, value: f64) {
    let result = (|| {
        let (row, col) = (size(row, "row")?, size(col, "col")?);
        // SAFETY: rooted by the caller; the write cannot reenter.
        unsafe {
            object(t).0.with_mut(|storage| match storage {
                Storage::Tensor(tensor) => {
                    let i = tensor.index(row, col)?;
                    tensor.data[i] = value as f32;
                    Ok(())
                }
                _ => unreachable!("checked tensor receiver"),
            })
        }
    })();
    finish(result, ());
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_rows(t: *const Object) -> Word {
    // SAFETY: rooted by the caller.
    int(unsafe { read(t, |tensor| tensor.rows) })
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_cols(t: *const Object) -> Word {
    // SAFETY: rooted by the caller.
    int(unsafe { read(t, |tensor| tensor.cols) })
}

/// # Safety
/// The caller roots both tensors.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_matmul(a: *const Object, b: *const Object) -> *const Object {
    // SAFETY: both rooted by the caller; reads only.
    let result = unsafe {
        read(a, |a| {
            read(b, |b| {
                if a.cols != b.rows {
                    return Err(Error::new(
                        Kind::ValueError,
                        format!(
                            "matmul shapes {}x{} and {}x{} do not align",
                            a.rows, a.cols, b.rows, b.cols
                        ),
                    ));
                }
                let mut out = Tensor::new(a.rows, b.cols)?;
                // i-k-j order: the inner loop walks contiguous rows of b and out.
                for i in 0..a.rows {
                    let row = &mut out.data[i * b.cols..(i + 1) * b.cols];
                    for k in 0..a.cols {
                        let scale = a.data[i * a.cols + k];
                        let b_row = &b.data[k * b.cols..(k + 1) * b.cols];
                        for (o, &x) in row.iter_mut().zip(b_row) {
                            *o += scale * x;
                        }
                    }
                }
                Ok(out)
            })
        })
    };
    finish(result.and_then(handle), std::ptr::null())
}

/// Elementwise `a + b`, where `b` has `a`'s shape or is one row broadcast
/// over every row of `a` (a bias).
///
/// # Safety
/// The caller roots both tensors.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_add(a: *const Object, b: *const Object) -> *const Object {
    // SAFETY: both rooted by the caller; reads only.
    let result = unsafe {
        read(a, |a| {
            read(b, |b| {
                if b.cols != a.cols || (b.rows != a.rows && b.rows != 1) {
                    return Err(Error::new(
                        Kind::ValueError,
                        format!(
                            "add shapes {}x{} and {}x{} do not broadcast",
                            a.rows, a.cols, b.rows, b.cols
                        ),
                    ));
                }
                let mut out = Tensor::new(a.rows, a.cols)?;
                for (i, o) in out.data.iter_mut().enumerate() {
                    let j = if b.rows == 1 { i % a.cols } else { i };
                    *o = a.data[i] + b.data[j];
                }
                Ok(out)
            })
        })
    };
    finish(result.and_then(handle), std::ptr::null())
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_relu(a: *const Object) -> *const Object {
    // SAFETY: rooted by the caller; reads only.
    let result = unsafe {
        read(a, |a| {
            let mut out = Tensor::new(a.rows, a.cols)?;
            for (o, &x) in out.data.iter_mut().zip(&a.data) {
                *o = x.max(0.0);
            }
            Ok(out)
        })
    };
    finish(result.and_then(handle), std::ptr::null())
}

/// The column of the row's largest value; the first one on ties, as torch.
///
/// # Safety
/// The caller roots the tensor and passes a tagged int word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_argmax_row(t: *const Object, row: Word) -> Word {
    let result = (|| {
        let row = size(row, "row")?;
        // SAFETY: rooted by the caller; reads only.
        unsafe {
            read(t, |tensor| {
                if row >= tensor.rows || tensor.cols == 0 {
                    return Err(Error::new(Kind::IndexError, "tensor index out of range"));
                }
                let values = &tensor.data[row * tensor.cols..(row + 1) * tensor.cols];
                let mut best = 0;
                for (j, &v) in values.iter().enumerate() {
                    if v > values[best] {
                        best = j;
                    }
                }
                Ok(int(best))
            })
        }
    })();
    finish(result, 0)
}

fn shape_error(what: &str, a: &Tensor, b: &Tensor) -> Error {
    Error::new(
        Kind::ValueError,
        format!(
            "{what} shapes {}x{} and {}x{} do not match",
            a.rows, a.cols, b.rows, b.cols
        ),
    )
}

/// A new tensor of `rows` x `cols` from one function of each output index.
fn build(rows: usize, cols: usize, f: impl Fn(usize, usize) -> f32) -> Result<Tensor> {
    let mut out = Tensor::new(rows, cols)?;
    for r in 0..rows {
        for c in 0..cols {
            out.data[r * cols + c] = f(r, c);
        }
    }
    Ok(out)
}

/// Run a kernel over one rooted tensor and return a new tensor handle.
unsafe fn unary(t: *const Object, f: impl FnOnce(&Tensor) -> Result<Tensor>) -> *const Object {
    // SAFETY: rooted by the caller; kernels only read.
    let result = unsafe { read(t, f) };
    finish(result.and_then(handle), std::ptr::null())
}

/// # Safety
/// The caller roots the bytes and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_from_u8(
    data: *const Bytes,
    rows: Word,
    cols: Word,
) -> *const Object {
    let result = (|| {
        let mut tensor = Tensor::new(size(rows, "rows")?, size(cols, "cols")?)?;
        // SAFETY: the caller roots the bytes for this call.
        let bytes = unsafe { &*data };
        if bytes.len() != tensor.data.len() {
            return Err(Error::new(
                Kind::ValueError,
                format!(
                    "from_u8 needs {} bytes, got {}",
                    tensor.data.len(),
                    bytes.len()
                ),
            ));
        }
        for (value, &byte) in tensor.data.iter_mut().zip(bytes.iter()) {
            *value = f32::from(byte);
        }
        handle(tensor)
    })();
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots the tensor and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_reshape(
    t: *const Object,
    rows: Word,
    cols: Word,
) -> *const Object {
    let shape = size(rows, "rows").and_then(|r| Ok((r, size(cols, "cols")?)));
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            let (rows, cols) = shape?;
            if rows.checked_mul(cols) != Some(a.data.len()) {
                return Err(Error::new(
                    Kind::RuntimeError,
                    format!(
                        "shape '[{rows}, {cols}]' is invalid for input of size {}",
                        a.data.len()
                    ),
                ));
            }
            let mut out = Tensor::new(rows, cols)?;
            out.data.copy_from_slice(&a.data);
            Ok(out)
        })
    }
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_div_scalar(t: *const Object, x: f64) -> *const Object {
    // torch divides a float32 tensor by a Python float in float32.
    let x = x as f32;
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            build(a.rows, a.cols, |r, c| a.data[r * a.cols + c] / x)
        })
    }
}

/// # Safety
/// The caller roots all three tensors.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_linear(
    x: *const Object,
    w: *const Object,
    b: *const Object,
) -> *const Object {
    // SAFETY: all rooted by the caller; reads only.
    let result = unsafe {
        read(x, |x| {
            read(w, |w| {
                read(b, |b| {
                    if x.cols != w.cols {
                        return Err(shape_error("linear input and weight", x, w));
                    }
                    if b.rows != 1 || b.cols != w.rows {
                        return Err(shape_error("linear weight and bias", w, b));
                    }
                    // Each output is a dot product of two contiguous rows.
                    build(x.rows, w.rows, |i, j| {
                        let xs = &x.data[i * x.cols..(i + 1) * x.cols];
                        let ws = &w.data[j * w.cols..(j + 1) * w.cols];
                        let mut acc = 0.0f32;
                        for (p, q) in xs.iter().zip(ws) {
                            acc += p * q;
                        }
                        acc + b.data[j]
                    })
                })
            })
        })
    };
    finish(result.and_then(handle), std::ptr::null())
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_softmax_rows(t: *const Object) -> *const Object {
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            let mut out = Tensor::new(a.rows, a.cols)?;
            for r in 0..a.rows {
                let row = &a.data[r * a.cols..(r + 1) * a.cols];
                let dst = &mut out.data[r * a.cols..(r + 1) * a.cols];
                let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let mut total = 0.0f32;
                for (d, &v) in dst.iter_mut().zip(row) {
                    *d = (v - max).exp();
                    total += *d;
                }
                for d in dst.iter_mut() {
                    *d /= total;
                }
            }
            Ok(out)
        })
    }
}

/// Each row's first largest column, as torch's argmax picks on ties.
fn row_argmax(a: &Tensor, r: usize) -> usize {
    let row = &a.data[r * a.cols..(r + 1) * a.cols];
    let mut best = 0;
    for (j, &v) in row.iter().enumerate() {
        if v > row[best] {
            best = j;
        }
    }
    best
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_argmax_rows(t: *const Object) -> *const Object {
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            if a.cols == 0 {
                return Err(Error::new(Kind::IndexError, "argmax of an empty row"));
            }
            build(1, a.rows, |_, r| row_argmax(a, r) as f32)
        })
    }
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_max_rows(t: *const Object) -> *const Object {
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            if a.cols == 0 {
                return Err(Error::new(Kind::IndexError, "max of an empty row"));
            }
            build(1, a.rows, |_, r| a.data[r * a.cols + row_argmax(a, r)])
        })
    }
}

/// # Safety
/// The caller roots both tensors.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_eq(a: *const Object, b: *const Object) -> *const Object {
    // SAFETY: both rooted by the caller; reads only.
    let result = unsafe {
        read(a, |a| {
            read(b, |b| {
                if (a.rows, a.cols) != (b.rows, b.cols) {
                    return Err(shape_error("eq", a, b));
                }
                build(a.rows, a.cols, |r, c| {
                    let i = r * a.cols + c;
                    if a.data[i] == b.data[i] { 1.0 } else { 0.0 }
                })
            })
        })
    };
    finish(result.and_then(handle), std::ptr::null())
}

/// # Safety
/// The caller roots the tensor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_sum(t: *const Object) -> f64 {
    // SAFETY: rooted by the caller.
    unsafe { read(t, |a| a.data.iter().map(|&v| f64::from(v)).sum()) }
}

/// # Safety
/// The caller roots the tensor and passes tagged int words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tensor_slice_cols(
    t: *const Object,
    start: Word,
    stop: Word,
) -> *const Object {
    let bounds = size(start, "start").and_then(|s| Ok((s, size(stop, "stop")?)));
    // SAFETY: rooted by the caller.
    unsafe {
        unary(t, |a| {
            let (start, stop) = bounds?;
            let stop = stop.min(a.cols);
            let start = start.min(stop);
            build(a.rows, stop - start, |r, c| a.data[r * a.cols + start + c])
        })
    }
}
