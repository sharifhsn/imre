//! array.array for the integer and floating-point typecodes: compact little-endian
//! storage, with CPython's range checks and error messages.

use super::exceptions::{Error, Kind, Result, finish};
use super::{Bytes, Object, Storage, StorageCell, Str, object};
use crate::Int;
use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive};

pub(super) struct Array {
    code: u8,
    bytes: Vec<u8>,
}

/// One element, read or about to be written.
enum Number {
    Int(BigInt),
    Float(f64),
}

fn item_size(code: u8) -> usize {
    match code {
        b'b' | b'B' => 1,
        b'h' | b'H' => 2,
        b'i' | b'I' | b'f' => 4,
        _ => 8,
    }
}

fn signed(code: u8) -> bool {
    matches!(code, b'b' | b'h' | b'i' | b'l' | b'q')
}

fn big(value: &Int) -> BigInt {
    value
        .as_small()
        .map_or_else(|| value.big().as_ref().clone(), BigInt::from)
}

fn overflow(message: &str) -> Error {
    Error::new(Kind::OverflowError, message)
}

/// The range check for one integer element, in CPython's order and wording.
fn encode_int(code: u8, value: &BigInt) -> Result<u64> {
    let size = item_size(code);
    let bits = size * 8;
    let too_large_long = || overflow("Python int too large to convert to C long");
    let too_large_unsigned = || overflow("Python int too large to convert to C unsigned long");
    let negative_unsigned = || overflow("can't convert negative value to unsigned int");
    match code {
        b'b' | b'B' | b'h' | b'H' | b'i' => {
            let long = value.to_i64().ok_or_else(too_large_long)?;
            let (low, high, name) = match code {
                b'b' => (-128, 127, "signed char"),
                b'B' => (0, 255, "unsigned byte integer"),
                b'h' => (-32768, 32767, "signed short integer"),
                b'H' => (0, 65535, "unsigned short"),
                _ => (i64::from(i32::MIN), i64::from(i32::MAX), "signed integer"),
            };
            if long < low {
                return Err(overflow(&format!("{name} is less than minimum")));
            }
            if long > high {
                return Err(overflow(&format!("{name} is greater than maximum")));
            }
            Ok(long as u64)
        }
        b'I' | b'L' => {
            if value.is_negative() {
                return Err(negative_unsigned());
            }
            let long = value.to_u64().ok_or_else(too_large_unsigned)?;
            if code == b'I' && long > u64::from(u32::MAX) {
                return Err(overflow("unsigned int is greater than maximum"));
            }
            Ok(long)
        }
        b'l' => value.to_i64().map(|n| n as u64).ok_or_else(too_large_long),
        b'q' => value
            .to_i64()
            .map(|n| n as u64)
            .ok_or_else(|| overflow("int too big to convert")),
        _ => {
            debug_assert_eq!(bits, 64);
            if value.is_negative() {
                return Err(overflow("can't convert negative int to unsigned"));
            }
            value
                .to_u64()
                .ok_or_else(|| overflow("int too big to convert"))
        }
    }
}

impl Array {
    fn new(code: u8) -> Result<Self> {
        if !b"bBhHiIlLqQfd".contains(&code) {
            return Err(Error::new(
                Kind::ValueError,
                "bad typecode (must be b, B, u, w, h, H, i, I, l, L, q, Q, f or d)",
            ));
        }
        Ok(Self {
            code,
            bytes: Vec::new(),
        })
    }

    fn len(&self) -> usize {
        self.bytes.len() / item_size(self.code)
    }

    fn push(&mut self, value: &Number) -> Result<()> {
        let size = item_size(self.code);
        let mut raw = [0u8; 8];
        match value {
            Number::Int(n) => raw = encode_int(self.code, n)?.to_le_bytes(),
            Number::Float(x) if self.code == b'f' => raw[..4].copy_from_slice(&(*x as f32).to_le_bytes()),
            Number::Float(x) => raw = x.to_le_bytes(),
        }
        self.bytes
            .try_reserve(size)
            .map_err(|_| Error::new(Kind::MemoryError, ""))?;
        self.bytes.extend_from_slice(&raw[..size]);
        Ok(())
    }

    fn get(&self, index: usize) -> Number {
        let size = item_size(self.code);
        let mut raw = [0u8; 8];
        raw[..size].copy_from_slice(&self.bytes[index * size..][..size]);
        match self.code {
            b'f' => Number::Float(f64::from(f32::from_le_bytes(raw[..4].try_into().unwrap()))),
            b'd' => Number::Float(f64::from_le_bytes(raw)),
            code if signed(code) => {
                let shift = 64 - size * 8;
                Number::Int(BigInt::from((u64::from_le_bytes(raw) << shift) as i64 >> shift))
            }
            _ => Number::Int(BigInt::from(u64::from_le_bytes(raw))),
        }
    }

    fn position(&self, index: usize, assignment: bool) -> Result<usize> {
        // The operand is a tagged integer word: negative positions count from the end.
        let length = self.len();
        let index = unsafe { Int::borrow(index) };
        let signed_index = index.to_i64().filter(|n| {
            let n = if *n < 0 { n + length as i64 } else { *n };
            (0..length as i64).contains(&n)
        });
        signed_index
            .map(|n| if n < 0 { (n + length as i64) as usize } else { n as usize })
            .ok_or_else(|| {
                Error::new(
                    Kind::IndexError,
                    if assignment {
                        "array assignment index out of range"
                    } else {
                        "array index out of range"
                    },
                )
            })
    }
}

impl Storage {
    fn array(&self) -> &Array {
        let Self::Array(array) = self else {
            unreachable!("array receiver")
        };
        array
    }

    fn array_mut(&mut self) -> &mut Array {
        let Self::Array(array) = self else {
            unreachable!("array receiver")
        };
        array
    }
}

fn read<R>(array: &Object, f: impl FnOnce(&Storage) -> R) -> R {
    // SAFETY: the caller roots the array; no callback re-enters Python.
    unsafe { array.0.with(f) }
}

fn read_write<R>(array: &Object, f: impl FnOnce(&mut Storage) -> R) -> R {
    // SAFETY: the caller roots the array; no callback re-enters Python.
    unsafe { array.0.with_mut(f) }
}

fn integer(value: &BigInt) -> usize {
    Int::new(value.clone()).into_raw()
}

fn number_int(number: Number) -> usize {
    match number {
        Number::Int(n) => integer(&n),
        Number::Float(_) => unreachable!("integer array"),
    }
}

fn number_float(number: Number) -> f64 {
    match number {
        Number::Float(x) => x,
        Number::Int(_) => unreachable!("float array"),
    }
}

/// array(typecode): an empty array; the typecode operand is the character's code.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_new(code: usize) -> *const Object {
    // SAFETY: the operand is a rooted integer word.
    let code = unsafe { Int::borrow(code) }.to_i64().unwrap_or(0);
    let result = Array::new(u8::try_from(code).unwrap_or(0)).map(|array| {
        crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
            Storage::Array(Box::new(array)),
        ))))
    });
    finish(result, std::ptr::null())
}

/// Extend with 16-byte little-endian integers, or 8-byte doubles for a float array.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_extend_constants(array: &Object, blob: &Bytes) {
    let result = read_write(array, |storage| {
        let array = storage.array_mut();
        if matches!(array.code, b'f' | b'd') {
            for chunk in blob.chunks_exact(8) {
                let x = f64::from_le_bytes(chunk.try_into().unwrap());
                array.push(&Number::Float(x))?;
            }
        } else {
            for chunk in blob.chunks_exact(16) {
                let n = i128::from_le_bytes(chunk.try_into().unwrap());
                array.push(&Number::Int(BigInt::from(n)))?;
            }
        }
        Ok(())
    });
    finish(result, ())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_len(array: &Object) -> usize {
    Int::from_usize(read(array, |storage| storage.array().len())).into_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_getitem(array: &Object, index: usize) -> usize {
    let result = read(array, |storage| {
        let array = storage.array();
        Ok(number_int(array.get(array.position(index, false)?)))
    });
    finish(result, 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_getitem_float(array: &Object, index: usize) -> f64 {
    let result = read(array, |storage| {
        let array = storage.array();
        Ok(number_float(array.get(array.position(index, false)?)))
    });
    finish(result, 0.0)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_setitem(array: &Object, index: usize, value: usize) {
    // SAFETY: the operand is a rooted integer word.
    let value = big(&*unsafe { Int::borrow(value) });
    let result = read_write(array, |storage| {
        let array = storage.array_mut();
        let at = array.position(index, true)?;
        let size = item_size(array.code);
        let raw = encode_int(array.code, &value)?.to_le_bytes();
        array.bytes[at * size..][..size].copy_from_slice(&raw[..size]);
        Ok(())
    });
    finish(result, ())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_setitem_float(array: &Object, index: usize, value: f64) {
    let result = read_write(array, |storage| {
        let array = storage.array_mut();
        let at = array.position(index, true)?;
        let size = item_size(array.code);
        let mut tail = Array::new(array.code)?;
        tail.push(&Number::Float(value))?;
        array.bytes[at * size..][..size].copy_from_slice(&tail.bytes);
        Ok(())
    });
    finish(result, ())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_append(array: &Object, value: usize) {
    // SAFETY: the operand is a rooted integer word.
    let value = big(&*unsafe { Int::borrow(value) });
    let result = read_write(array, |storage| storage.array_mut().push(&Number::Int(value)));
    finish(result, ())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_append_float(array: &Object, value: f64) {
    let result = read_write(array, |storage| storage.array_mut().push(&Number::Float(value)));
    finish(result, ())
}

/// array.typecode as a one-character string.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_typecode(array: &Object) -> *const Str {
    let code = read(array, |storage| storage.array().code);
    let text = char::from(code).to_string();
    finish(
        Str::try_new(&text)
            .map_err(|_| Error::memory_error())
            .and_then(crate::checked_owned_str),
        std::ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_itemsize(array: &Object) -> usize {
    Int::from_usize(read(array, |storage| item_size(storage.array().code))).into_raw()
}

/// bisect over an integer array: the leftmost or rightmost insertion point.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_bisect(array: &Object, value: usize, right: usize) -> usize {
    // SAFETY: the operands are rooted integer words.
    let (value, right) = (big(&*unsafe { Int::borrow(value) }), unsafe { Int::borrow(right) });
    let right = right.to_i64() != Some(0);
    let found = read(array, |storage| {
        let array = storage.array();
        let (mut low, mut high) = (0, array.len());
        while low < high {
            let middle = (low + high) / 2;
            let Number::Int(item) = array.get(middle) else {
                unreachable!("integer array")
            };
            if if right { value < item } else { !(item < value) } {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    });
    Int::from_usize(found).into_raw()
}

/// bisect over a float array.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_array_bisect_float(array: &Object, value: f64, right: usize) -> usize {
    // SAFETY: the operand is a rooted integer word.
    let right = unsafe { Int::borrow(right) }.to_i64() != Some(0);
    let found = read(array, |storage| {
        let array = storage.array();
        let (mut low, mut high) = (0, array.len());
        while low < high {
            let middle = (low + high) / 2;
            let Number::Float(item) = array.get(middle) else {
                unreachable!("float array")
            };
            if if right { value < item } else { !(item < value) } {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    });
    Int::from_usize(found).into_raw()
}

