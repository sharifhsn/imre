//! Hexadecimal output uses the integer's magnitude, including for negative values.
use crate::Word;
use std::mem::MaybeUninit;
use std::ptr;

use num_traits::Signed;

use super::{Error, Int, Result, Str, finish};
use crate::objects::StringPart;

struct Format {
    width: usize,
    zero: bool,
    upper: bool,
    prefix: bool,
}

impl Format {
    fn new(width: u32, flags: u32) -> Self {
        Self {
            width: width as usize,
            zero: flags & 1 != 0,
            upper: flags & 2 != 0,
            prefix: flags & 4 != 0,
        }
    }

    fn length(&self, digits: usize, negative: bool) -> usize {
        self.width
            .max(digits + usize::from(negative) + 2 * usize::from(self.prefix))
    }

    fn write(
        &self,
        out: &mut [MaybeUninit<u8>],
        negative: bool,
        digits: usize,
        mut words: impl Iterator<Item = u64>,
    ) {
        let (head, body) = out.split_at_mut(out.len() - digits);
        let padding = head.len() - usize::from(negative) - 2 * usize::from(self.prefix);
        let start = if self.zero { 0 } else { padding };
        head.fill(MaybeUninit::new(if self.zero { b'0' } else { b' ' }));
        if negative {
            head[start].write(b'-');
        }
        if self.prefix {
            head[start + usize::from(negative)].write(b'0');
            head[start + usize::from(negative) + 1].write(if self.upper { b'X' } else { b'x' });
        }
        let alphabet = if self.upper {
            b"0123456789ABCDEF"
        } else {
            b"0123456789abcdef"
        };
        for chunk in body.rchunks_mut(16) {
            let mut word = words.next().expect("word count matches magnitude");
            for byte in chunk.iter_mut().rev() {
                byte.write(alphabet[(word & 15) as usize]);
                word >>= 4;
            }
        }
    }

    fn owned(&self, value: &Int) -> Result<*const Str> {
        let digits = value.bits().div_ceil(4).max(1) as usize;
        if let Some(n) = value.as_small() {
            self.string(n < 0, digits, std::iter::once(n.unsigned_abs()))
        } else {
            let n = value.big();
            self.string(n.is_negative(), digits, n.iter_u64_digits())
        }
    }

    fn string(
        &self,
        negative: bool,
        digits: usize,
        words: impl Iterator<Item = u64>,
    ) -> Result<*const Str> {
        let length = self.length(digits, negative);
        let mut text = Str::try_with_capacity(length).map_err(|_| Error::allocation())?;
        // SAFETY: write initializes exactly length bytes, all ASCII.
        unsafe {
            self.write(
                &mut text.spare_capacity_mut()[..length],
                negative,
                digits,
                words,
            );
            text.set_len(length);
        }
        crate::checked_owned_str(text)
    }
}

/// # Safety
/// The integer is rooted for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_hex_format(value: Word, width: u32, flags: u32) -> *const Str {
    // SAFETY: the caller lends its integer during formatting.
    let value = unsafe { Int::borrow(value) };
    finish(Format::new(width, flags).owned(&value), ptr::null())
}

/// Like imre_int_str_part_into, null indicates borrowed digits and address one an error.
///
/// # Safety
/// Root the integer and supply 40 writable bytes and a disjoint writable
/// descriptor. Width must be at most 40. Keep the span or returned owner
/// alive until the concatenation completes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_hex_part_into(
    value: Word,
    width: u32,
    flags: u32,
    buffer: *mut u8,
    part: *mut StringPart,
) -> *const Str {
    // SAFETY: the caller roots the input.
    let value = unsafe { Int::borrow(value) };
    let fmt = Format::new(width, flags);
    if let Some(n) = value.as_small() {
        let digits = value.bits().div_ceil(4).max(1) as usize;
        let length = fmt.length(digits, n < 0);
        // SAFETY: a small value uses at most 16 digits, a sign and a prefix.
        // The compiler bounds the padded width to the scratch capacity.
        unsafe {
            let out = std::slice::from_raw_parts_mut(buffer.cast(), length);
            fmt.write(out, n < 0, digits, std::iter::once(n.unsigned_abs()));
            part.write(StringPart {
                data: buffer,
                length: length as Word,
            });
        }
        return ptr::null();
    }
    let owner = finish(fmt.owned(&value), ptr::null());
    // SAFETY: the caller supplies the descriptor and takes the owner or error sentinel.
    unsafe { crate::objects::owned_part(owner, part) }
}
