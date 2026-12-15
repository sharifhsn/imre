//! Dynamic columns in a private delimited row. The frame owns the source
//! through the last write; only the common prefix needs cached boundaries.
use super::{Error, Int, StringPart, field_boundaries, index};
use crate::{Word, usize_of};

#[repr(C)]
pub struct Row {
    count: Word,
    text: StringPart,
    separator: u8,
    ends: [usize; 8],
}

// LLVM reads the tagged length at offset zero and reserves twelve words.
const _: () = assert!(size_of::<Row>() <= 12 * size_of::<Word>());

/// # Safety
/// The input is an immutable StringPart (raw UTF-8, or a Str handle when
/// length is Word::MAX) rooted through every use of the output. The
/// delimiter is ASCII. Output is aligned, unaliased storage for one Row.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_row_prepare(
    data: *const u8,
    length: Word,
    output: *mut Row,
    separator: u32,
    trim: bool,
) {
    let source = StringPart { data, length };
    // SAFETY: the descriptor's bytes remain live until the row is discarded.
    let mut input = unsafe { source.as_str().as_bytes() };
    if trim {
        while matches!(input.last(), Some(b'\r' | b'\n')) {
            input = &input[..input.len() - 1];
        }
    }
    let mut ends = [input.len(); 8];
    let mut i = 0;
    field_boundaries(input, separator as u8, |end| {
        if i < ends.len() {
            ends[i] = end;
        }
        i += 1;
        true
    });
    if i >= super::MAX_LIST_LEN {
        super::fail("MemoryError", "sequence allocation failed");
    }
    let row = Row {
        count: (((i + 1) << 1) | 1) as Word,
        text: StringPart {
            data: input.as_ptr(),
            length: input.len() as Word,
        },
        separator: separator as u8,
        ends,
    };
    // SAFETY: output is an aligned frame slot shared with no other operation.
    unsafe { output.write(row) };
}

impl Row {
    /// # Safety
    /// The row's immutable text remains rooted until the write completes.
    unsafe fn project(&self, at: &Int) -> Result<StringPart, Error> {
        let i = index(crate::list_subscript_index(at)?, usize_of(self.count >> 1))?;
        if i < self.ends.len() {
            let start = if i == 0 { 0 } else { self.ends[i - 1] + 1 };
            Ok(StringPart {
                // SAFETY: an existing column begins at zero or just after an ASCII separator.
                data: unsafe { self.text.data.add(start) },
                length: (self.ends[i] - start) as Word,
            })
        } else {
            // SAFETY: the source is immutable and the cached ends are ASCII boundaries.
            let text = unsafe { self.text.as_str() };
            let tail = &text[self.ends[self.ends.len() - 1] + 1..];
            let s = tail
                .split(self.separator as char)
                .nth(i - self.ends.len())
                .expect("validated column");
            Ok(StringPart {
                data: s.as_ptr(),
                length: s.len() as Word,
            })
        }
    }
}

/// # Safety
/// The input row and index are rooted, and the caller keeps the row alive
/// through consumption of the part. Output is aligned and writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_row_part(row: *const Row, at: Word, out: *mut StringPart) -> u32 {
    // SAFETY: the compiler preserves both owners. Failure leaves the output unused.
    unsafe {
        match (*row).project(&Int::borrow(at)) {
            Ok(part) => {
                out.write(part);
                1
            }
            Err(error) => error.returning(0),
        }
    }
}
