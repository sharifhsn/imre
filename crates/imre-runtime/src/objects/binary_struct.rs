//! Pack and unpack compiler-checked binary layouts without parsing a Python format.
use crate::Word;

use super::{
    Bytes, Error, Int, Kind, bytes,
    records::{RecordDescriptor, imre_record_try_new},
    words::{OwnedWord, WordKind},
};
use crate::BytesOwner;
use num_traits::ToPrimitive;
use std::ops::Range;

// A byte-order flag followed by (code, offset, size) with little-endian u32s.
fn fields(layout: &[u8]) -> impl ExactSizeIterator<Item = (u8, Range<usize>)> + '_ {
    layout[1..].as_chunks::<9>().0.iter().map(|field| {
        let start = u32::from_le_bytes(field[1..5].try_into().unwrap()) as usize;
        let width = u32::from_le_bytes(field[5..9].try_into().unwrap()) as usize;
        (field[0], start..start + width)
    })
}

fn number(value: &Int, code: u8, width: usize) -> Result<u64, Error> {
    let signed = code.is_ascii_lowercase();
    let bound = 1i128 << (width * 8 - usize::from(signed));
    let min = if signed { -bound } else { 0 };
    let n = value
        .as_small()
        .map(i128::from)
        .or_else(|| value.big().to_i128());
    if let Some(n) = n
        && (min..bound).contains(&n)
    {
        return Ok(n as u64);
    }
    Err(Error::new(
        Kind::StructError,
        format!(
            "'{}' format requires {min} <= number <= {}",
            char::from(code),
            bound - 1
        ),
    ))
}

/// # Safety
/// The compiler supplies a static layout and roots one word per field in its exact representation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_struct_pack(
    layout: *const u8,
    len: Word,
    size: Word,
    args: *const Word,
) -> *const Bytes {
    let (len, size) = (crate::usize_of(len), crate::usize_of(size));
    // SAFETY: constant emitted by the compiler with this exact length.
    let layout = unsafe { std::slice::from_raw_parts(layout, len) };
    let result = (|| {
        let mut output = bytes::allocate(size)?;
        output.resize(size, 0);
        for (index, (code, range)) in fields(layout).enumerate() {
            // SAFETY: the checker enforces arity and roots each argument.
            let arg = unsafe { *args.add(index) };
            let target = &mut output[range];
            let width = target.len();
            let bits = match code {
                b's' | b'c' => {
                    // SAFETY: both fields require immutable bytes.
                    let data = unsafe { &*(arg as *const Bytes) };
                    if code == b'c' && data.len() != 1 {
                        return Err(Error::new(
                            Kind::StructError,
                            "char format requires a bytes object of length 1",
                        ));
                    }
                    let count = data.len().min(width);
                    target[..count].copy_from_slice(&data[..count]);
                    continue;
                }
                b'?' | b'd' => arg as u64,
                b'f' => {
                    let value = f64::from_bits(arg as u64);
                    let narrowed = value as f32;
                    if value.is_finite() && narrowed.is_infinite() {
                        return Err(Error::new(
                            Kind::OverflowError,
                            "float too large to pack with f format",
                        ));
                    }
                    u64::from(narrowed.to_bits())
                }
                _ => {
                    // SAFETY: all remaining fields require an exact tagged integer.
                    let value = unsafe { Int::borrow(arg) };
                    number(&value, code, width)?
                }
            };
            if layout[0] != 0 {
                target.copy_from_slice(&bits.to_le_bytes()[..width]);
            } else {
                target.copy_from_slice(&bits.to_be_bytes()[8 - width..]);
            }
        }
        Ok(output)
    })();
    match result {
        Ok(data) => BytesOwner::into_raw(BytesOwner::new(data)),
        Err(error) => error.returning(std::ptr::null()),
    }
}

fn decode(code: u8, data: &[u8], little: bool) -> OwnedWord {
    if matches!(code, b'c' | b's') {
        return OwnedWord {
            word: BytesOwner::into_raw(bytes::copied_bytes(data)) as Word,
            kind: WordKind::new(8),
        };
    }
    let mut buf = [0; 8];
    let bits = if little {
        buf[..data.len()].copy_from_slice(data);
        u64::from_le_bytes(buf)
    } else {
        buf[8 - data.len()..].copy_from_slice(data);
        u64::from_be_bytes(buf)
    };
    let (kind, word) = match code {
        b'?' => (1, Word::from(bits != 0)),
        b'f' => (7, f64::from(f32::from_bits(bits as u32)).to_bits() as Word),
        b'd' => (7, bits as Word),
        c if c.is_ascii_lowercase() => {
            let shift = 64 - data.len() * 8;
            let n = ((bits << shift) as i64) >> shift;
            (
                2,
                Int::small(n)
                    .unwrap_or_else(|| Int::new(n.into()))
                    .into_raw(),
            )
        }
        _ => (2, Int::new(bits.into()).into_raw()),
    };
    OwnedWord {
        word,
        kind: WordKind::new(kind),
    }
}

/// # Safety
/// The layout is a compiler constant of the given length and input is rooted immutable bytes.
/// The static tuple descriptor has exactly one matching field per layout entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_struct_unpack(
    layout: *const u8,
    len: Word,
    size: Word,
    input: *const Bytes,
    record: *const RecordDescriptor,
) -> *const Word {
    let (len, size) = (crate::usize_of(len), crate::usize_of(size));
    // SAFETY: both sources remain immutable and live throughout decoding.
    let (layout, data) = unsafe { (std::slice::from_raw_parts(layout, len), &*input) };
    if data.len() != size {
        return Error::new(
            Kind::StructError,
            format!("unpack requires a buffer of {size} bytes"),
        )
        .returning(std::ptr::null());
    }
    // SAFETY: the compiler emitted the descriptor and layout from the same checked fields.
    let tuple = unsafe { imre_record_try_new(record) };
    if tuple.is_null() {
        return tuple;
    }
    for (index, (code, range)) in fields(layout).enumerate() {
        let field = decode(code, &data[range], layout[0] != 0);
        // SAFETY: the new tuple has one uninitialized slot of this exact kind at index.
        unsafe { field.initialize_record_field(tuple.add(index)) };
    }
    tuple
}
