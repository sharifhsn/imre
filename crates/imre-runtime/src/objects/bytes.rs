//! Immutable byte values with exact ownership, Python repr, and strict UTF-8.
use crate::{Word, usize_of};

mod decimal;
mod output_window;
mod prepend;

pub(super) use decimal::DecimalRow;

use crate::StrOwner;

use num_traits::ToPrimitive;
use ruff_python_literal::escape::{AsciiEscape, Escape};

use super::exceptions::{Error, Kind, Result, finish};
use super::sequences::{SliceIndices, contiguous_slice};
use super::words::{OwnedWord, WordKind, Words};
use super::{Bytes, Int, List, Object, Storage, StorageCell, Str, fail};

/// Reserves an entire immutable result before copying any bytes into it.
pub(super) fn allocate(length: usize) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    value
        .try_reserve_exact(length)
        .map_err(|_| Error::memory_error())?;
    Ok(value)
}

/// Creates an empty mutable byte sequence for native bytearray operations.
#[unsafe(no_mangle)]
pub extern "C" fn imre_bytearray_new() -> *const Object {
    bytearray(Vec::new())
}

fn bytearray(data: Vec<u8>) -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ByteArray(data),
    ))))
}

impl Storage {
    pub(super) fn bytearray(&self) -> &[u8] {
        let Self::ByteArray(bytes) = self else {
            unreachable!()
        };
        bytes
    }

    fn bytearray_mut(&mut self) -> &mut Vec<u8> {
        let Self::ByteArray(bytes) = self else {
            unreachable!()
        };
        bytes
    }
}

/// Reserves before mutation, including self-extension where the source can move.
fn bytearray_reserve(bytes: &mut Vec<u8>, additional: usize) -> Result<()> {
    bytes
        .try_reserve(additional)
        .map_err(|_| Error::new(Kind::MemoryError, "bytearray allocation failed"))
}

fn extend_bytearray(target: &mut Vec<u8>, source: &[u8]) -> Result<i32> {
    bytearray_reserve(target, source.len())?;
    target.extend_from_slice(source);
    Ok(1)
}

/// # Safety
/// The bytearray and canonical integer remain rooted throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_append(output: *const Object, value: Word) -> i32 {
    // All integers in range(256) have a small tag and fit in nine bits.
    if (value ^ 1) & !0x1fe != 0 {
        return finish(
            Err(Error::new(
                Kind::ValueError,
                "byte must be in range(0, 256)",
            )),
            0,
        );
    }
    // SAFETY: the source byte is independent of the rooted buffer; no callback runs.
    let result = unsafe {
        super::object(output)
            .0
            .with_mut(|s| extend_bytearray(s.bytearray_mut(), &[(value >> 1) as u8]))
    };
    finish(result, 0)
}

/// # Safety
/// The mutable receiver and immutable bytes source are rooted and distinct.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_extend_bytes(
    output: *const Object,
    source: *const Bytes,
) -> i32 {
    // SAFETY: an immutable bytes allocation cannot alias the mutable bytearray.
    let result = unsafe {
        super::object(output)
            .0
            .with_mut(|s| extend_bytearray(s.bytearray_mut(), &*source))
    };
    finish(result, 0)
}

/// # Safety
/// Both arguments are rooted bytearrays, including when they alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_iadd(output: *const Object, source: *const Object) -> i32 {
    // In-place concatenation exports the RHS as a buffer before resizing.
    // With a nonempty aliased RHS that export prevents the resize. Ordinary
    // .extend() handles self-extension separately and remains valid.
    if output == source {
        // SAFETY: the rooted receiver is only borrowed for the length test.
        if unsafe { super::object(output).0.with(|s| s.bytearray().is_empty()) } {
            return 1;
        }
        return Error::return_static_message(
            Kind::BufferError,
            "Existing exports of data: object cannot be re-sized",
            0,
        );
    }
    // SAFETY: distinct rooted bytearrays can use the normal extension path.
    unsafe { imre_bytearray_extend(output, source) }
}

/// # Safety
/// Both arguments are rooted bytearrays and may refer to the same object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_extend(
    output: *const Object,
    source: *const Object,
) -> i32 {
    // SAFETY: self-extension takes a single mutable borrow. Distinct objects hold distinct
    // vectors; copying their bytes cannot reenter Python or expose a borrow.
    let result = unsafe {
        super::object(output).0.with_mut(|target| {
            let target = target.bytearray_mut();
            if output == source {
                let len = target.len();
                bytearray_reserve(target, len)?;
                target.extend_from_within(..len);
                Ok(1)
            } else {
                super::object(source)
                    .0
                    .with(|s| extend_bytearray(target, s.bytearray()))
            }
        })
    };
    finish(result, 0)
}

/// # Safety
/// The caller roots the mutable bytearray for the duration of the reversal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_reverse(output: *const Object) {
    // SAFETY: reversing byte values cannot reenter Python or expose a reference.
    unsafe {
        super::object(output)
            .0
            .with_mut(|s| s.bytearray_mut().reverse())
    }
}

/// # Safety
/// The caller roots the bytearray for the duration of this read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_len(output: *const Object) -> Word {
    // SAFETY: this read cannot reenter Python or return a storage borrow.
    let length = unsafe { super::object(output).0.with(|s| s.bytearray().len()) };
    Int::from_usize(length).into_raw()
}

/// # Safety
/// The caller roots an immutable bytes value through the copy.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_copy(source: *const Bytes) -> *const Object {
    // SAFETY: no callbacks run before the copy is complete.
    let bytes = unsafe { &*source };
    finish(
        allocate(bytes.len()).map(|mut copy| {
            copy.extend_from_slice(bytes);
            bytearray(copy)
        }),
        std::ptr::null(),
    )
}

/// # Safety
/// Root the bytearray and integer bounds. Zero bounds represent None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_slice(
    value: *const Object,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Object {
    // SAFETY: the bounds are exact integers and cannot mutate the receiver.
    let result = unsafe {
        super::object(value).0.with(|s| {
            let bytes = s.bytearray();
            let indices = SliceIndices::new(bytes.len(), start, stop, step)?;
            let mut copy = allocate(indices.len())?;
            copy.extend(indices.map(|at| bytes[at]));
            Ok(bytearray(copy))
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// Root the bytearray and tagged integer. Zero signals a pending error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_get(value: *const Object, at: Word) -> Word {
    // SAFETY: reacquire storage on each read, so a loop may mutate the receiver.
    unsafe {
        super::object(value)
            .0
            .with(|s| bytes_get(s.bytearray(), at, "bytearray index out of range"))
    }
}

/// Copies the bytearray so that later mutations cannot change an existing bytes value.
///
/// # Safety
/// The caller roots the bytearray until the snapshot has been copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytearray_snapshot(output: *const Object) -> *const Bytes {
    // SAFETY: allocation and copying cannot reenter Python or leak a storage borrow.
    let result = unsafe {
        super::object(output).0.with(|s| {
            let bytes = s.bytearray();
            let mut copy = allocate(bytes.len())?;
            copy.extend_from_slice(bytes);
            Ok(crate::BytesOwner::into_raw(crate::BytesOwner::new(copy)))
        })
    };
    finish(result, std::ptr::null())
}

/// Private append-only integer list whose only consumer converts it to bytes.
pub(super) struct ByteOutput {
    bytes: Vec<u8>,
    invalid: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_byte_output_new() -> *const Object {
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::ByteOutput(ByteOutput {
            bytes: Vec::new(),
            invalid: false,
        }),
    ))))
}

/// Hints at most 256 bytes per private buffer. A loop can break or raise before
/// filling its output, and a failed hint must leave the next append unchanged.
///
/// # Safety
/// The builder is rooted or null. Root all three canonical range arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_byte_output_reserve_range(
    output: *const Object,
    start: Word,
    stop: Word,
    step: Word,
    per_iteration: Word,
) {
    let per_iteration = usize_of(per_iteration);
    if output.is_null() {
        return;
    }
    // SAFETY: the caller supplies the same captured operands as the range loop.
    let Some(trips) = (unsafe { crate::small_range_trips(start, stop, step) }) else {
        return;
    };
    let capacity = trips.saturating_mul(per_iteration).min(256);
    // SAFETY: the private output is rooted and no storage borrow escapes.
    unsafe {
        super::object(output).0.with_mut(|storage| {
            let Storage::ByteOutput(output) = storage else {
                unreachable!()
            };
            if output.bytes.is_empty() && output.bytes.capacity() < capacity {
                let _ = output.bytes.try_reserve_exact(capacity);
            }
        });
    }
}

impl ByteOutput {
    /// Publish a fixed-width append into slots the caller already reserved.
    fn append_reserved<const N: usize>(&mut self, words: [Word; N]) {
        let len = self.bytes.len();
        let invalid_bits = words.into_iter().fold(0, |bits, word| bits | (word ^ 1));
        if invalid_bits & !0x1fe != 0 {
            self.invalid = true;
        }
        for (slot, word) in self.bytes.spare_capacity_mut()[..N].iter_mut().zip(words) {
            slot.write((word >> 1) as u8);
        }
        // SAFETY: the slice above bounds-checks and initializes all N spare slots.
        unsafe { self.bytes.set_len(len + N) };
    }

    /// Grow a full buffer, preserving any prefix that fits if the allocation fails.
    #[cold]
    #[inline(never)]
    fn grow_and_append<const N: usize>(&mut self, words: [Word; N]) -> i32 {
        let count = N.min(super::MAX_LIST_LEN - self.bytes.len());
        let writable = if self.bytes.try_reserve(count).is_ok() {
            count
        } else {
            count.min(self.bytes.capacity() - self.bytes.len())
        };
        if writable == N {
            self.append_reserved(words);
            return 1;
        }
        for word in words.into_iter().take(writable) {
            self.invalid |= word & !0x1fe != 1;
            self.bytes.push((word >> 1) as u8);
        }
        super::exceptions::sequence_allocation_failed();
        0
    }
}

/// # Safety
/// Root the private output and its canonical integer arguments for this call.
unsafe fn append_bytes<const N: usize>(output: *const Object, words: [Word; N]) -> i32 {
    // SAFETY: only compiler-generated appends access this rooted private object.
    unsafe {
        super::object(output).0.with_mut(|storage| {
            let Storage::ByteOutput(output) = storage else {
                unreachable!()
            };
            let len = output.bytes.len();
            if output.bytes.capacity() - len < N || len > super::MAX_LIST_LEN - N {
                return output.grow_and_append(words);
            }
            output.append_reserved(words);
            1
        })
    }
}

/// # Safety
/// Root the private output and the exact integer throughout the append.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_byte_output_append(output: *const Object, word: Word) -> i32 {
    // SAFETY: the caller roots both the output and the canonical integer.
    unsafe { append_bytes(output, [word]) }
}

/// # Safety
/// Root the private output and both already-evaluated exact integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_byte_output_append_pair(
    output: *const Object,
    first: Word,
    second: Word,
) -> i32 {
    // SAFETY: the caller roots the output and both canonical integers.
    unsafe { append_bytes(output, [first, second]) }
}

/// # Safety
/// Root the private output at its sole consuming bytes() expression.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_byte_output_finish(output: *const Object) -> *const Bytes {
    // SAFETY: no Python-visible reference can observe the buffer transfer.
    let result = unsafe {
        super::object(output).0.with_mut(|storage| {
            let Storage::ByteOutput(output) = storage else {
                unreachable!()
            };
            if output.invalid {
                return Err(byte_range_error());
            }
            if output.bytes.len() <= 1 {
                return try_copied_bytes(&output.bytes).map(crate::BytesOwner::into_raw);
            }
            Ok(crate::BytesOwner::into_raw(crate::BytesOwner::new(
                std::mem::take(&mut output.bytes),
            )))
        })
    };
    finish(result, std::ptr::null())
}

/// Decode the bytes after argument conversion in either calling convention.
pub(crate) fn integer_from_bytes(bytes: &[u8], little: bool, signed: bool) -> Int {
    use num_bigint::{BigInt, Sign};
    let number = match (little, signed) {
        (true, true) => BigInt::from_signed_bytes_le(bytes),
        (false, true) => BigInt::from_signed_bytes_be(bytes),
        (true, false) => BigInt::from_bytes_le(Sign::Plus, bytes),
        (false, false) => BigInt::from_bytes_be(Sign::Plus, bytes),
    };
    Int::new(number)
}

/// # Safety
/// The caller roots the exact immutable byte string through the conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_from_bytes_order(bytes: *const Bytes, little: u32) -> Word {
    // SAFETY: the immutable, rooted bytes are borrowed only during conversion.
    integer_from_bytes(unsafe { &*bytes }, little != 0, false).into_raw()
}

/// Encode an integer at a fixed width after Python argument conversion.
pub(crate) fn integer_bytes(
    value: &Int,
    size: isize,
    little: bool,
    signed: bool,
) -> Result<Vec<u8>> {
    if size < 0 {
        return Err(Error::new(
            Kind::ValueError,
            "length argument must be non-negative",
        ));
    }
    let size = size as usize;
    if size > crate::MAX_BYTES_LEN {
        return Err(Error::new(Kind::OverflowError, "byte string is too large"));
    }
    // CPython allocates the result before checking whether the integer fits.
    let mut output = Vec::new();
    output
        .try_reserve_exact(size)
        .map_err(|_| Error::memory_error())?;
    let value = value.big();
    let negative = value.sign() == num_bigint::Sign::Minus;
    if negative && !signed {
        return Err(Error::new(
            Kind::OverflowError,
            "can't convert negative int to unsigned",
        ));
    }
    let bits = value.bits();
    // At a signed boundary the negative power of two already includes its sign bit.
    let sign_bit = signed && bits != 0 && !(negative && value.trailing_zeros() == Some(bits - 1));
    if (bits + u64::from(sign_bit)).div_ceil(8) > size as u64 {
        return Err(Error::new(Kind::OverflowError, "int too big to convert"));
    }
    output.resize(size, 0u8);
    for (byte, source) in output
        .iter_mut()
        .zip(value.iter_u32_digits().flat_map(u32::to_le_bytes))
    {
        *byte = source;
    }
    if negative {
        let mut carry = true;
        for byte in &mut output {
            (*byte, carry) = (!*byte).overflowing_add(u8::from(carry));
        }
    }
    if !little {
        output.reverse();
    }
    Ok(output)
}

/// Convert exact typed operands using the width and sign rules of int.to_bytes.
///
/// # Safety
/// The caller roots both integer words and the byte order string throughout the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_int_to_bytes(
    value: Word,
    length: Word,
    order: *const Str,
    signed: bool,
) -> *const Bytes {
    // SAFETY: generated code holds all three owners until the call returns.
    let (value, length, order) = unsafe { (Int::borrow(value), Int::borrow(length), &*order) };
    let result = (|| {
        let size = length
            .to_i64()
            .and_then(|n| isize::try_from(n).ok())
            .ok_or_else(|| {
                Error::new(
                    Kind::OverflowError,
                    "Python int too large to convert to C ssize_t",
                )
            })?;
        let little = match order.as_str() {
            "big" => false,
            "little" => true,
            _ => {
                return Err(Error::new(
                    Kind::ValueError,
                    "byteorder must be either 'little' or 'big'",
                ));
            }
        };
        let bytes = integer_bytes(&value, size, little, signed)?;
        crate::BytesOwner::try_new(bytes)
            .map(crate::BytesOwner::into_raw)
            .map_err(|_| Error::memory_error())
    })();
    finish(result, std::ptr::null())
}

/// Converts a Python index-sized argument without truncating large integers.
pub(super) fn native_size(value: &Int) -> Result<isize> {
    value
        .as_small()
        .and_then(|value| isize::try_from(value).ok())
        .or_else(|| value.big().to_isize())
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "cannot fit 'int' into an index-sized integer",
            )
        })
}

/// Uses Ruff's byte repr rules, including quote choice and lowercase hex escapes.
pub(super) fn repr(value: &[u8]) -> Result<Str> {
    let mut output = String::new();
    write_quoted_repr(&mut super::values::ReprWriter(&mut output), value)
        .map_err(|_| Error::allocation())?;
    Ok(Str::from(output))
}

/// Write the Python bytes representation, including its chosen quote and escapes.
pub(crate) fn write_repr(output: &mut String, value: &[u8]) {
    write_quoted_repr(output, value).expect("writing to a String cannot fail");
}

pub(super) fn write_quoted_repr(
    output: &mut impl super::values::ReprTarget,
    value: &[u8],
) -> std::fmt::Result {
    let escaped = AsciiEscape::new_repr(value);
    let layout = escaped.layout();
    let size = layout
        .len
        .and_then(|body| body.checked_add(3))
        .ok_or(std::fmt::Error)?;
    let output = output.quoted_buffer(size)?;
    write_escaped(output, escaped)
}

pub(crate) fn write_repr_to(output: &mut impl std::fmt::Write, bytes: &[u8]) -> std::fmt::Result {
    write_escaped(output, AsciiEscape::new_repr(bytes))
}

fn write_escaped(output: &mut impl std::fmt::Write, escaped: AsciiEscape<'_>) -> std::fmt::Result {
    let quote = escaped.layout().quote.as_char();
    output.write_char('b')?;
    output.write_char(quote)?;
    escaped.write_body(output)?;
    output.write_char(quote)
}

/// CPython shares the empty byte string and each possible one-byte field.
/// Publish each entry only after both its buffer and owner are allocated.
pub(super) fn try_copied_bytes(data: &[u8]) -> Result<crate::BytesOwner> {
    use std::sync::OnceLock;
    #[cfg(target_pointer_width = "64")]
    static ALPHABET: [OnceLock<crate::BytesOwner>; 257] = [const { OnceLock::new() }; 257];
    // The 32-bit owner uses non-atomic reference counts.
    #[cfg(target_pointer_width = "32")]
    thread_local! {
        static ALPHABET: [OnceLock<crate::BytesOwner>; 257] = const { [const { OnceLock::new() }; 257] };
    }
    let index = match data {
        [] => 256,
        [byte] => usize::from(*byte),
        _ => return owned_input(data),
    };
    let get = |slot: &OnceLock<crate::BytesOwner>| {
        if let Some(owner) = slot.get() {
            return Ok(owner.clone());
        }
        let fresh = owned_input(data)?;
        Ok(slot.get_or_init(|| fresh).clone())
    };
    #[cfg(target_pointer_width = "64")]
    return get(&ALPHABET[index]);
    #[cfg(target_pointer_width = "32")]
    ALPHABET.with(|alphabet| get(&alphabet[index]))
}

pub(super) fn copied_bytes(data: &[u8]) -> crate::BytesOwner {
    try_copied_bytes(data).unwrap_or_else(|_| fail("MemoryError", "bytes allocation failed"))
}

/// # Safety
/// `data` points to `length` initialized bytes for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_literal(data: *const u8, length: Word) -> *const Bytes {
    let length = usize_of(length);
    // SAFETY: the compiler passes a live constant byte array, including for length zero.
    let data = unsafe { std::slice::from_raw_parts(data, length) };
    crate::BytesOwner::into_raw(copied_bytes(data))
}

/// # Safety
/// The caller roots one bytes allocation, or passes null for an absent optional.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_retain(value: *const Bytes) {
    if !value.is_null() {
        // SAFETY: the rooted pointer identifies an exact crate::BytesOwner allocation.
        unsafe { retained(value) };
    }
}

/// Returns a new owner of the caller's rooted immutable bytes.
unsafe fn retained(value: *const Bytes) -> *const Bytes {
    // SAFETY: the caller roots this exact crate::BytesOwner allocation.
    unsafe { crate::retain_bytes(value) };
    value
}

/// # Safety
/// Transfers one bytes owner, or accepts null during nullable/partial cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_release(value: *const Bytes) {
    if !value.is_null() {
        // SAFETY: the caller transfers one exact crate::BytesOwner reference.
        unsafe { crate::release_bytes(value) };
    }
}

fn join_decimal(separator: &str, data: &[u8]) -> *const Str {
    let joined = DecimalRow::new("", separator, data, "")
        .ok_or_else(Error::memory_error)
        .and_then(|row| row.materialize());
    finish(joined.map(StrOwner::into_raw), std::ptr::null())
}

/// # Safety
/// The caller roots the separator, bytes and both optional integer bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_decimal_bytes_slice(
    separator: *const Str,
    data: *const Bytes,
    start: Word,
    stop: Word,
) -> *const Str {
    // SAFETY: all inputs are rooted and no borrowed bytes escape.
    unsafe { join_decimal(&*separator, contiguous_slice(&*data, start, stop)) }
}

/// # Safety
/// The caller roots the separator, bytearray and both optional integer bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_join_decimal_bytearray_slice(
    separator: *const Str,
    data: *const Object,
    start: Word,
    stop: Word,
) -> *const Str {
    // SAFETY: take the borrow after bound evaluation. Normalizing integers
    // and formatting bytes cannot invoke callbacks or mutate this buffer.
    unsafe {
        super::object(data).0.with(|storage| {
            join_decimal(
                &*separator,
                contiguous_slice(storage.bytearray(), start, stop),
            )
        })
    }
}

/// Encodes exact bytes as lowercase hexadecimal digits.
///
/// # Safety
/// The caller roots the immutable bytes through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_hex(value: *const Bytes) -> *const Str {
    // SAFETY: the input remains rooted until encoding finishes.
    let text = super::hash_hex(unsafe { &*value }).and_then(crate::checked_owned_str);
    finish(text, std::ptr::null())
}

/// # Safety
/// The immutable bytes value remains rooted throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_str(value: *const Bytes) -> *const Str {
    // SAFETY: the rooted input is immutable and repr retains no borrowed data.
    finish(
        repr(unsafe { &*value }).and_then(|text| {
            StrOwner::try_new(text)
                .map(StrOwner::into_raw)
                .map_err(|_| Error::allocation())
        }),
        std::ptr::null(),
    )
}

/// # Safety
/// The immutable bytes value remains rooted throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_print_bytes(value: *const Bytes) {
    // SAFETY: the rooted input is immutable and repr retains no borrowed data.
    match repr(unsafe { &*value }) {
        Ok(text) => crate::output_text(&text),
        Err(error) => error.raise(),
    }
}

/// # Safety
/// The immutable bytes value remains rooted throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_len(value: *const Bytes) -> Word {
    // SAFETY: the input's allocation cannot change while rooted.
    Int::from_usize(unsafe { &*value }.len()).into_raw()
}

/// Borrow the contiguous buffer for a native loop over immutable bytes.
///
/// # Safety
/// The caller roots `value` until the last byte read and provides a writable length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_span(value: *const Bytes, length: *mut usize) -> *const u8 {
    // SAFETY: the caller keeps the immutable allocation alive and owns the output.
    unsafe {
        let bytes = &*value;
        length.write(bytes.len());
        bytes.c_span()
    }
}

/// Tests emptiness without constructing a tagged length.
///
/// # Safety
/// The immutable bytes value remains rooted throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_truthy(value: *const Bytes) -> u32 {
    // SAFETY: the input's allocation cannot change while rooted.
    u32::from(!unsafe { &*value }.is_empty())
}

/// Returns a signed ordering result (-1, 0, 1) for unsigned byte lexicographic order.
///
/// # Safety
/// Both exact immutable byte handles remain rooted throughout the comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_compare(left: *const Bytes, right: *const Bytes) -> i32 {
    // SAFETY: both immutable inputs remain alive and no borrow escapes.
    unsafe { (&*left).cmp(&*right) as i32 }
}

/// # Safety
/// The caller roots the immutable byte strings throughout this comparison.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_affix(
    bytes: *const Bytes,
    affix: *const Bytes,
    suffix: bool,
) -> bool {
    // SAFETY: the compiler checked both exact bytes operands.
    let (bytes, affix) = unsafe { (&*bytes, &*affix) };
    if suffix {
        bytes.ends_with(affix)
    } else {
        bytes.starts_with(affix)
    }
}

pub(crate) fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(haystack, needle).is_some()
}

pub(crate) fn bytes_contains_int(haystack: &[u8], needle: &Int) -> Result<bool> {
    let byte = needle
        .as_small()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| Error::new(Kind::ValueError, "byte must be in range(0, 256)"))?;
    Ok(memchr::memchr(byte, haystack).is_some())
}

/// Tests for an immutable subsequence; the empty needle matches even empty bytes.
///
/// # Safety
/// Both byte handles remain rooted throughout the search.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_contains(needle: *const Bytes, haystack: *const Bytes) -> u32 {
    // SAFETY: both byte buffers are immutable and rooted for the call.
    unsafe { u32::from(bytes_contains(&*haystack, &*needle)) }
}

/// Integer needles are byte values, including on an empty haystack, not indices.
///
/// # Safety
/// Root the canonical integer and immutable bytes; pending error state is clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_contains_int(needle: Word, haystack: *const Bytes) -> u32 {
    // SAFETY: the caller keeps both the canonical integer and immutable bytes rooted.
    let (number, haystack) = unsafe { (Int::borrow(needle), &*haystack) };
    finish(bytes_contains_int(haystack, &number).map(u32::from), 0)
}

/// # Safety
/// Root the bytes value and exact integer index; pending error state is clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_get(value: *const Bytes, at: Word) -> Word {
    // SAFETY: the immutable bytes allocation remains rooted throughout the read.
    unsafe { bytes_get(&*value, at, "index out of range") }
}

#[inline]
unsafe fn bytes_get(value: &[u8], at: Word, message: &str) -> Word {
    // The sign check matters even with bounds checking: an unsigned shift of a
    // negative tagged index could fit an exceptionally large bytes allocation.
    if at & 1 != 0
        && (at as i64) >= 0
        && let Some(&byte) = value.get(usize_of(at >> 1))
    {
        return (Word::from(byte) << 1) | 1;
    }
    // SAFETY: the caller roots the exact canonical integer and bytes value.
    unsafe { bytes_get_slow(value, at, message) }
}

/// # Safety
/// `value` roots immutable bytes and `at` is an exact nonnegative native index,
/// not a tagged integer. Enter with no pending error. The result is a canonical
/// tagged byte, or zero with the same IndexError as ordinary bytes indexing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_get_index(value: *const Bytes, at: Word) -> Word {
    let at = usize_of(at);
    // SAFETY: the immutable bytes allocation remains rooted throughout the read.
    if let Some(&byte) = unsafe { &*value }.get(at) {
        (Word::from(byte) << 1) | 1
    } else {
        bytes_index_error(at)
    }
}

/// Preserves index-sized conversion errors without expanding the checked load.
#[cold]
#[inline(never)]
fn bytes_index_error(at: usize) -> Word {
    let message = if at > isize::MAX as usize {
        "cannot fit 'int' into an index-sized integer"
    } else {
        "index out of range"
    };
    Error::new(Kind::IndexError, message).returning(0)
}

/// Keeps negative/BigInt normalization and exception construction outside the
/// small checked-load wrapper imported into native caller loops.
///
/// # Safety
/// `at` is a rooted canonical integer handle and pending error state is clear.
#[cold]
#[inline(never)]
unsafe fn bytes_get_slow(value: &[u8], at: Word, message: &str) -> Word {
    // SAFETY: the exact integer remains rooted until the result has been copied.
    let at = unsafe { Int::borrow(at) };
    let result = (|| {
        let at = native_size(&at).map_err(|_| {
            Error::new(
                Kind::IndexError,
                "cannot fit 'int' into an index-sized integer",
            )
        })?;
        let at = if at < 0 {
            at + value.len() as isize
        } else {
            at
        };
        let byte = usize::try_from(at)
            .ok()
            .and_then(|at| value.get(at))
            .ok_or_else(|| Error::new(Kind::IndexError, message))?;
        Ok(Int::from_usize(usize::from(*byte)).into_raw())
    })();
    finish(result, 0)
}

/// # Safety
/// Root the bytes value and nonzero integer bounds; zero means None/omitted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_slice(
    value: *const Bytes,
    start: Word,
    stop: Word,
    step: Word,
) -> *const Bytes {
    // SAFETY: all source owners remain rooted through normalization and copying.
    let result = unsafe {
        let bytes = &*value;
        SliceIndices::new(bytes.len(), start, stop, step).and_then(|slice| {
            if let Some(range) = slice.contiguous_range() {
                if range.len() == bytes.len() {
                    return Ok(retained(value));
                }
                return try_copied_bytes(&bytes[range]).map(crate::BytesOwner::into_raw);
            }
            let mut result = allocate(slice.len())?;
            result.extend(slice.map(|at| bytes[at]));
            Ok(crate::BytesOwner::into_raw(crate::BytesOwner::new(result)))
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// Root the integer count; pending error state must be clear on entry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_count(count: Word) -> *const Bytes {
    // SAFETY: the count is an exact canonical integer rooted by the caller.
    let count = unsafe { Int::borrow(count) };
    let result = (|| {
        let count = native_size(&count)?;
        if count < 0 {
            return Err(Error::new(Kind::ValueError, "negative count"));
        }
        let mut value = allocate(count as usize)?;
        value.resize(count as usize, 0);
        Ok(crate::BytesOwner::into_raw(crate::BytesOwner::new(value)))
    })();
    finish(result, std::ptr::null())
}

fn byte_range_error() -> Error {
    Error::new(Kind::ValueError, "bytes must be in range(0, 256)")
}

fn checked_byte(word: usize) -> Result<u8> {
    // Exactly the tagged integers in range(256), including NUL.
    if (word ^ 1) & !0x1fe != 0 {
        return Err(byte_range_error());
    }
    Ok((word >> 1) as u8)
}

/// # Safety
/// Root an exact list[int]; no mutation or callback can occur during conversion.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_list(value: *const List) -> *const Bytes {
    // SAFETY: the rooted list is borrowed only until the immutable result is owned.
    let result = unsafe {
        (&*value).0.with(|values| {
            match values.as_slice() {
                [] => return try_copied_bytes(&[]),
                [n] => return try_copied_bytes(&[checked_byte(n.0)?]),
                _ => {}
            }
            let mut result = allocate(values.len())?;
            for (output, input) in result.spare_capacity_mut()[..values.len()]
                .chunks_mut(64)
                .zip(values.chunks(64))
            {
                // Canonical tagged bytes have bit zero set and no bits above
                // bit eight. This reduction permits vectorized validation;
                // chunking bounds speculative work before an invalid element.
                let mut invalid = 0;
                for (slot, value) in output.iter_mut().zip(input) {
                    invalid |= value.0 ^ 1;
                    slot.write((value.0 >> 1) as u8);
                }
                if invalid & !0x1fe != 0 {
                    // Every invalid exact Int has this same error; no value
                    // conversion can call user code or dereference a heap word.
                    return Err(byte_range_error());
                }
            }
            // SAFETY: equal-length chunk pairs initialized every output byte.
            // An error leaves only unpublished u8 values, which need no cleanup.
            result.set_len(values.len());
            Ok(crate::BytesOwner::new(result))
        })
    };
    finish(result.map(crate::BytesOwner::into_raw), std::ptr::null())
}

/// Copy two byte slices into one owned result after checking the total allocation.
pub(crate) fn concat_bytes(left: &[u8], right: &[u8]) -> Result<Vec<u8>> {
    join_bytes(&[left, right])
}

fn join_bytes(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let length = parts
        .iter()
        .try_fold(0usize, |len, part| len.checked_add(part.len()))
        .ok_or_else(|| Error::new(Kind::MemoryError, "bytes allocation failed"))?;
    let mut result = allocate(length)?;
    for part in parts {
        result.extend_from_slice(part);
    }
    Ok(result)
}

/// # Safety
/// The three immutable byte inputs remain rooted; the caller owns the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_interpolate(
    prefix: *const Bytes,
    value: *const Bytes,
    suffix: *const Bytes,
) -> *const Bytes {
    // SAFETY: each pointer refers to an exact immutable input rooted by the caller.
    let result = unsafe { join_bytes(&[&*prefix, &*value, &*suffix]) }
        .map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes)));
    finish(result, std::ptr::null())
}

/// An unchanged immutable sequence keeps its original owner.
pub(crate) fn repeat_bytes(bytes: &[u8], count: &Int) -> Result<Option<Vec<u8>>> {
    let count = native_size(count)?.max(0) as usize;
    if count == 1 || bytes.is_empty() {
        return Ok(None);
    }
    let length = bytes
        .len()
        .checked_mul(count)
        .filter(|length| *length <= isize::MAX as usize)
        .ok_or_else(|| Error::new(Kind::OverflowError, "repeated bytes are too long"))?;
    let mut result = allocate(length)?;
    for _ in 0..count {
        result.extend_from_slice(bytes);
    }
    Ok(Some(result))
}

/// # Safety
/// Both immutable byte inputs remain rooted; the caller owns the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_concat(
    left: *const Bytes,
    right: *const Bytes,
) -> *const Bytes {
    // SAFETY: both exact immutable inputs remain rooted throughout the copy.
    let (left_bytes, right_bytes) = unsafe { (&*left, &*right) };
    if left_bytes.is_empty() || right_bytes.is_empty() {
        // SAFETY: the nonempty operand, or either empty operand, remains rooted.
        return unsafe { retained(if left_bytes.is_empty() { right } else { left }) };
    }
    let result = concat_bytes(left_bytes, right_bytes)
        .map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes)));
    finish(result, std::ptr::null())
}

/// # Safety
/// Root the byte sequence and exact integer count; pending error state is clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_repeat(value: *const Bytes, count: Word) -> *const Bytes {
    // SAFETY: both exact immutable inputs remain rooted throughout repetition.
    let (bytes, count) = unsafe { (&*value, Int::borrow(count)) };
    let result = repeat_bytes(bytes, &count).map(|repeated| match repeated {
        None => {
            // SAFETY: repetition preserves this rooted immutable input.
            unsafe { retained(value) }
        }
        Some(bytes) => crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes)),
    });
    finish(result, std::ptr::null())
}

/// # Safety
/// Root an exact valid-UTF-8 string; returned bytes own a copy of its encoding.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_str_encode(value: *const Str) -> *const Bytes {
    // SAFETY: the input is rooted and its encoded bytes remain readable for the copy.
    let value = unsafe { &*value };
    // SAFETY: the UTF-8 byte slice satisfies the literal helper's initialized range.
    unsafe { imre_bytes_literal(value.as_ptr(), value.len() as Word) }
}

/// Retain an immutable copy of a borrowed input buffer.
pub(crate) fn owned_input(value: &[u8]) -> Result<crate::BytesOwner> {
    // Use room in the final machine word for a C terminator. If rounding
    // exceeds an allocation limit, an exact copy is still sufficient.
    let mut bytes = Vec::new();
    let rounded = value.len().next_multiple_of(size_of::<usize>());
    if bytes.try_reserve_exact(rounded).is_err() {
        bytes = allocate(value.len())?;
    }
    bytes.extend_from_slice(value);
    crate::BytesOwner::try_new(bytes).map_err(|_| Error::memory_error())
}

pub(super) fn split_field(source: &crate::BytesOwner, field: &[u8]) -> Result<crate::BytesOwner> {
    if field.len() == source.len() {
        Ok(source.clone())
    } else {
        try_copied_bytes(field)
    }
}

fn split_bytes(source: &crate::BytesOwner, sep: Option<&[u8]>, limit: usize) -> Result<Words> {
    let mut parts = Words::new(8);
    let mut push = |field: &[u8]| -> Result<()> {
        parts
            .values
            .try_reserve(1)
            .map_err(|_| Error::memory_error())?;
        let part = split_field(source, field)?;
        parts.values.push(crate::BytesOwner::into_raw(part) as Word);
        Ok(())
    };
    if let Some(sep) = sep {
        if sep.is_empty() {
            return Err(Error::new(Kind::ValueError, "empty separator"));
        }
        let mut start = 0;
        for end in memchr::memmem::find_iter(source.as_slice(), sep).take(limit) {
            push(&source[start..end])?;
            start = end + sep.len();
        }
        push(&source[start..])?;
    } else {
        // Python's bytes whitespace includes vertical tab. At the limit,
        // discard leading whitespace but preserve the entire remaining tail.
        let space = |b: &u8| matches!(*b, b' ' | b'\t'..=b'\r');
        let mut rest = source.as_slice();
        let mut remaining = limit;
        while let Some(start) = rest.iter().position(|b| !space(b)) {
            rest = &rest[start..];
            if remaining == 0 {
                push(rest)?;
                break;
            }
            let end = rest.iter().position(space).unwrap_or(rest.len());
            push(&rest[..end])?;
            rest = &rest[end..];
            remaining -= 1;
        }
    }
    Ok(parts)
}

/// # Safety
/// Both inputs stay rooted. Null chars selects Python's bytes whitespace.
/// Mode is 0 for both ends, 1 for leading, or 2 for trailing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_strip(
    value: *const Bytes,
    chars: *const Bytes,
    mode: u32,
) -> *const Bytes {
    // SAFETY: the caller holds both immutable inputs through the copy.
    let (source, chars) = unsafe { (&*value, chars.as_ref()) };
    let mut members = [false; 256];
    for &byte in chars.map_or(&b" \t\n\x0b\x0c\r"[..], Bytes::as_slice) {
        members[usize::from(byte)] = true;
    }
    let keep = |&byte: &u8| !members[usize::from(byte)];
    let mut field = source.as_slice();
    if mode != 2 {
        let start = field.iter().position(keep).unwrap_or(field.len());
        field = &field[start..];
    }
    if mode != 1 {
        let end = field.iter().rposition(keep).map_or(0, |at| at + 1);
        field = &field[..end];
    }
    if field.len() == source.len() {
        // SAFETY: an unchanged result can share its caller's immutable input.
        return unsafe { retained(value) };
    }
    finish(
        try_copied_bytes(field).map(crate::BytesOwner::into_raw),
        std::ptr::null(),
    )
}

/// # Safety
/// Both byte handles and the integer stay rooted. A null separator means None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_split(
    value: *const Bytes,
    separator: *const Bytes,
    maxsplit: Word,
) -> *const Object {
    // SAFETY: These inputs are immutable and remain live through the split.
    let (source, sep, maxsplit) = unsafe {
        (
            crate::acquire_bytes(value as Word),
            separator.as_ref(),
            Int::borrow(maxsplit),
        )
    };
    super::finish_object(
        super::text::split_limit(&maxsplit)
            .and_then(|limit| split_bytes(&source, sep.map(Bytes::as_slice), limit))
            .map(Words::into_storage),
    )
}

/// A borrowed slice must become the immutable byte object in the exception arguments.
pub(super) fn decode_error(value: &[u8], error: std::str::Utf8Error) -> Error {
    match owned_input(value) {
        Ok(bytes) => decode_owned_error(bytes, error),
        Err(error) => error,
    }
}

pub(super) fn ascii_decode_error(data: &[u8], index: usize) -> Error {
    let issue = DecodeIssue {
        encoding: "ascii",
        start: index,
        end: index + 1,
        reason: "ordinal not in range(128)",
    };
    if data.len() == 1 {
        issue.owned_error(copied_bytes(data))
    } else {
        issue.error(data)
    }
}

/// Most decoders already own the immutable input. Retain it only on the failing path.
pub(super) fn decode_owned_error(value: crate::BytesOwner, error: std::str::Utf8Error) -> Error {
    DecodeIssue::utf8(&value, 0, error).owned_error(value)
}

/// A failing decode sequence uses offsets in the whole input, including after resuming.
pub(crate) struct DecodeIssue {
    pub(crate) encoding: &'static str,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) reason: &'static str,
}

impl DecodeIssue {
    pub(super) fn utf8(data: &[u8], offset: usize, error: std::str::Utf8Error) -> Self {
        let start = offset + error.valid_up_to();
        let end = error
            .error_len()
            .map_or(data.len(), |length| start + length);
        let reason = match error.error_len() {
            None => "unexpected end of data",
            Some(_) if !(0xc2..=0xf4).contains(&data[start]) => "invalid start byte",
            _ => "invalid continuation byte",
        };
        Self {
            encoding: "utf-8",
            start,
            end,
            reason,
        }
    }

    fn message(&self, data: &[u8]) -> String {
        let Self {
            encoding,
            start,
            end,
            reason,
        } = *self;
        let location = if end == start + 1 {
            format!("byte 0x{:02x} in position {start}", data[start])
        } else {
            format!("bytes in position {start}-{}", end - 1)
        };
        format!("'{encoding}' codec can't decode {location}: {reason}")
    }

    fn owned_error(&self, value: crate::BytesOwner) -> Error {
        let message = self.message(&value);
        Error::unicode_decode(
            self.encoding,
            value,
            self.start..self.end,
            self.reason,
            message,
        )
    }

    pub(crate) fn error(&self, data: &[u8]) -> Error {
        match owned_input(data) {
            Ok(bytes) => self.owned_error(bytes),
            Err(error) => error,
        }
    }
}

/// Describe invalid UTF-8 without copying the input into a Python bytes object.
pub(super) fn utf8_error_details(
    value: &[u8],
    error: std::str::Utf8Error,
) -> (std::ops::Range<usize>, &'static str, String) {
    let issue = DecodeIssue::utf8(value, 0, error);
    (issue.start..issue.end, issue.reason, issue.message(value))
}

/// # Safety
/// Root exact bytes; invalid UTF-8 returns null and sets UnicodeDecodeError.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_decode(value: *const Bytes) -> *const Str {
    // SAFETY: immutable bytes remain rooted throughout decoding and error rendering.
    let bytes = unsafe { &*value };
    let result = std::str::from_utf8(bytes)
        .map(|text| StrOwner::into_raw(StrOwner::new(Str::from(text))))
        // SAFETY: this caller still roots the exact byte object passed to the failing decode.
        .map_err(|error| {
            // SAFETY: this exact bytes input remains rooted; acquire takes an owner for the error.
            decode_owned_error(unsafe { crate::acquire_bytes(value as Word) }, error)
        });
    finish(result, std::ptr::null())
}

/// Decode strict ASCII, reporting the first offending byte as CPython does.
///
/// # Safety
/// The caller roots the immutable input through validation and copying.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_decode_ascii(value: *const Bytes) -> *const Str {
    // SAFETY: the exact bytes remain owned by the caller.
    let data = unsafe { &*value };
    let result = if let Some(index) = data.iter().position(|b| !b.is_ascii()) {
        Err(ascii_decode_error(data, index))
    } else {
        let text = std::str::from_utf8(data).expect("ASCII is valid UTF-8");
        Str::try_new(text)
            .map(|s| StrOwner::into_raw(StrOwner::new(s)))
            .map_err(|_| Error::allocation())
    };
    finish(result, std::ptr::null())
}

/// Splits a strict UTF-8 decode without copying the whole input.
///
/// # Safety
/// The exact bytes remain rooted through validation and splitting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_decode_splitlines(value: *const Bytes) -> *const Object {
    // SAFETY: the caller roots the immutable bytes through the split.
    let bytes = unsafe { &*value };
    let result = std::str::from_utf8(bytes)
        // SAFETY: this caller still roots the exact byte object passed to the failing decode.
        .map_err(|error| decode_owned_error(unsafe { crate::acquire_bytes(value as Word) }, error))
        .and_then(|text| {
            super::split_lines(text, |range| super::text::try_owned_string(&text[range]))
        });
    finish(result, std::ptr::null())
}

/// Validates UTF-8 before later comprehension captures and retains the input.
/// The compiler may then gather characters from these immutable bytes without
/// allocating an intermediate string. Failure matches ordinary bytes.decode().
///
/// # Safety
/// Root an exact bytes value; success transfers an additional owner of the same
/// allocation. Invalid UTF-8 returns null and sets UnicodeDecodeError.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_bytes_validate_utf8(value: *const Bytes) -> *const Bytes {
    // SAFETY: the caller roots immutable bytes throughout validation and errors.
    let bytes = unsafe { &*value };
    if let Err(error) = std::str::from_utf8(bytes) {
        // SAFETY: the validator's caller roots this exact immutable byte owner.
        return decode_owned_error(unsafe { crate::acquire_bytes(value as Word) }, error)
            .returning(std::ptr::null());
    }
    // SAFETY: the rooted exact crate::BytesOwner allocation provides the returned owner.
    unsafe { retained(value) }
}

/// A cursor owns its immutable input independently of the user's source binding.
pub(super) struct BytesIterator {
    owner: crate::BytesOwner,
    position: usize,
}

impl BytesIterator {
    pub(super) fn next(&mut self) -> Option<(OwnedWord, Option<OwnedWord>)> {
        let byte = *self.owner.get(self.position)?;
        self.position += 1;
        let word = Int::from_usize(usize::from(byte)).into_raw();
        // SAFETY: an immediate integer transfers its canonical owned word.
        let value = unsafe { OwnedWord::from_owned(word, WordKind::new(2)) };
        Some((value, None))
    }
}

/// # Safety
/// Root exact bytes; release the returned cursor on every loop exit.
pub(super) unsafe fn iter(value: *const Bytes) -> *const Object {
    // SAFETY: the rooted source acquires an independent owner for the cursor.
    let owner = unsafe { crate::acquire_bytes(value as Word) };
    crate::ObjectOwner::into_raw(crate::ObjectOwner::new(Object(StorageCell::new(
        Storage::BytesIterator(BytesIterator { owner, position: 0 }),
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::exceptions::{
        imre_error_pending, imre_error_take, imre_exception_matches, imre_exception_message,
    };
    use crate::{BigInt, MAX_SMALL, MIN_SMALL};

    /// Consumes one indexing failure and checks the exact public diagnostic.
    fn assert_index_error(expected: &str) {
        let error = imre_error_take();
        assert!(!error.is_null());
        // SAFETY: taking the pending exception transfers one live owner, and
        // message extraction returns another independently owned string.
        unsafe {
            let error = crate::ObjectOwner::from_raw(error);
            assert_eq!(
                imre_exception_matches(crate::ObjectOwner::as_ptr(&error), Kind::IndexError as u32),
                1
            );
            let message =
                StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
            assert_eq!(message.as_str(), expected);
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn unchanged_bytes_results_share_the_input_allocation() {
        let value = crate::BytesOwner::new(vec![0, 1, 2]);
        let empty = crate::BytesOwner::new(Vec::new());
        let input = crate::BytesOwner::as_ptr(&value);
        let empty_ptr = crate::BytesOwner::as_ptr(&empty);
        // SAFETY: the two byte owners root the inputs, and each result transfers one owner.
        unsafe {
            for result in [
                imre_bytes_slice(input, 0, 0, 0),
                imre_bytes_repeat(input, Int::small(1).unwrap().into_raw()),
                imre_bytes_concat(input, empty_ptr),
                imre_bytes_concat(empty_ptr, input),
            ] {
                assert!(crate::BytesOwner::ptr_eq(
                    &crate::BytesOwner::from_raw(result),
                    &value
                ));
            }
        }
        assert_eq!(crate::BytesOwner::strong_count(&value), 1);
    }

    #[test]
    fn indexed_bytes_preserve_tagged_zero_signed_bounds_and_bigint_errors() {
        let bytes = Bytes::from((0..=u8::MAX).collect::<Vec<_>>());
        assert_eq!(imre_error_pending(), 0);
        // SAFETY: bytes and each canonical integer index remain rooted, and
        // every error below is consumed before entering another indexed read.
        unsafe {
            for byte in 0..=u8::MAX {
                let positive = Int::from_usize(usize::from(byte));
                let negative = Int::small(i64::from(byte) - 256).unwrap();
                let expected = (usize::from(byte) << 1) | 1;
                assert_eq!(imre_bytes_get(&bytes, positive.0), expected);
                assert_eq!(imre_bytes_get(&bytes, negative.0), expected);
                assert_eq!(imre_bytes_get_index(&bytes, usize::from(byte)), expected);
                assert_eq!(imre_error_pending(), 0);
            }
            let huge = BigInt::from(1_u8) << 100_u32;
            let errors = [
                (Int::from_usize(256), "index out of range"),
                (Int::small(-257).unwrap(), "index out of range"),
                (Int::small(MIN_SMALL).unwrap(), "index out of range"),
                (Int::small(MAX_SMALL).unwrap(), "index out of range"),
                (Int::new(BigInt::from(MAX_SMALL) + 1), "index out of range"),
                (Int::new(BigInt::from(isize::MIN)), "index out of range"),
                (
                    Int::new(huge.clone()),
                    "cannot fit 'int' into an index-sized integer",
                ),
                (
                    Int::new(-huge),
                    "cannot fit 'int' into an index-sized integer",
                ),
            ];
            for (index, expected) in errors {
                assert_eq!(imre_bytes_get(&bytes, index.0), 0);
                assert_index_error(expected);
                assert_eq!(imre_bytes_get(&bytes, 1), 1);
            }
            for (index, expected) in [
                (bytes.len(), "index out of range"),
                (isize::MAX as usize, "index out of range"),
                (
                    isize::MAX as usize + 1,
                    "cannot fit 'int' into an index-sized integer",
                ),
                (usize::MAX, "cannot fit 'int' into an index-sized integer"),
            ] {
                assert_eq!(imre_bytes_get_index(&bytes, index), 0);
                assert_index_error(expected);
                assert_eq!(imre_bytes_get_index(&bytes, 0), 1);
            }
            let empty = Bytes::default();
            assert_eq!(imre_bytes_get(&empty, 1), 0);
            assert_index_error("index out of range");
            assert_eq!(imre_bytes_get_index(&empty, 0), 0);
            assert_index_error("index out of range");
        }
    }

    #[test]
    fn ascii_decode_error_owns_copied_bytes_and_offsets() {
        let input = crate::BytesOwner::new(b"a\xffb".to_vec());
        // SAFETY: input roots the bytes until the decoder returns.
        assert!(unsafe { imre_bytes_decode_ascii(crate::BytesOwner::as_ptr(&input)) }.is_null());
        assert_eq!(crate::BytesOwner::strong_count(&input), 1);
        drop(input);
        // SAFETY: taking the pending error transfers its owner.
        let error = unsafe { crate::ObjectOwner::from_raw(imre_error_take()) };
        // SAFETY: error roots the exception, and repr transfers a new string owner.
        let repr = unsafe {
            crate::StrOwner::from_raw(crate::objects::exceptions::imre_exception_repr(
                crate::ObjectOwner::as_ptr(&error),
            ))
        };
        assert_eq!(
            repr.as_str(),
            r"UnicodeDecodeError('ascii', b'a\xffb', 1, 2, 'ordinal not in range(128)')"
        );
        let singleton = copied_bytes(b"\xff");
        let distinct = crate::BytesOwner::new(vec![0xff]);
        let error = ascii_decode_error(&distinct, 0);
        assert_eq!(crate::BytesOwner::strong_count(&distinct), 1);
        assert!(std::ptr::eq(
            error.decode_args().unwrap().object,
            singleton.as_slice()
        ));
    }

    #[test]
    fn utf8_validation_preserves_identity_ownership_and_decode_errors() {
        for text in ["", "ascii\0", "é\u{10ffff}"] {
            let source = crate::BytesOwner::new(text.as_bytes().to_vec());
            let observer = source.clone();
            // SAFETY: validation borrows one rooted input and transfers one
            // owner of that same allocation, which outlives the original root.
            unsafe {
                let result = imre_bytes_validate_utf8(crate::BytesOwner::as_ptr(&source));
                assert_eq!(result, crate::BytesOwner::as_ptr(&source));
                let result = crate::BytesOwner::from_raw(result);
                assert_eq!(crate::BytesOwner::strong_count(&source), 3);
                drop(source);
                assert_eq!(result.as_slice(), text.as_bytes());
                drop(result);
                assert_eq!(crate::BytesOwner::strong_count(&observer), 1);
            }
        }
        for bytes in [vec![0xff], vec![b'a', 0xe2, 0x82], vec![b'a', 0xe2, b' ']] {
            let source = crate::BytesOwner::new(bytes);
            // SAFETY: each failure transfers one exception; both are consumed
            // before the next call, and failed validation acquires no owner.
            unsafe {
                assert!(imre_bytes_decode(crate::BytesOwner::as_ptr(&source)).is_null());
                let ordinary = crate::ObjectOwner::from_raw(imre_error_take());
                let expected = StrOwner::from_raw(imre_exception_message(
                    crate::ObjectOwner::as_ptr(&ordinary),
                ));
                assert!(imre_bytes_validate_utf8(crate::BytesOwner::as_ptr(&source)).is_null());
                let error = crate::ObjectOwner::from_raw(imre_error_take());
                assert_eq!(
                    imre_exception_matches(
                        crate::ObjectOwner::as_ptr(&error),
                        Kind::UnicodeDecodeError as u32
                    ),
                    1
                );
                let message =
                    StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)));
                assert_eq!(message, expected);
                // Both failures own the original bytes for exception repr, without copying them.
                assert_eq!(crate::BytesOwner::strong_count(&source), 3);
                drop(error);
                drop(ordinary);
                assert_eq!(crate::BytesOwner::strong_count(&source), 1);
                assert_eq!(imre_error_pending(), 0);
            }
        }
    }

    #[test]
    fn byte_output_transfers_its_allocation_at_conversion() {
        // SAFETY: the sole owner roots this private builder through conversion.
        unsafe {
            let output = crate::ObjectOwner::from_raw(imre_byte_output_new());
            imre_byte_output_reserve_range(std::ptr::null(), 1, 2001, 3, 2);
            imre_byte_output_reserve_range(
                crate::ObjectOwner::as_ptr(&output),
                1,
                2001,
                3,
                usize::MAX,
            );
            output.0.with(|storage| {
                let Storage::ByteOutput(output) = storage else {
                    unreachable!()
                };
                assert_eq!(output.bytes.capacity(), 256);
                assert!(output.bytes.is_empty());
            });
            assert_eq!(
                imre_byte_output_append_pair(crate::ObjectOwner::as_ptr(&output), 1, 511),
                1
            );
            let buffer = output.0.with(|storage| {
                let Storage::ByteOutput(output) = storage else {
                    unreachable!()
                };
                output.bytes.as_ptr()
            });
            let result = crate::BytesOwner::from_raw(imre_byte_output_finish(
                crate::ObjectOwner::as_ptr(&output),
            ));
            drop(output);
            assert_eq!(result.as_slice().as_ptr(), buffer);
            assert_eq!(result.as_slice(), [0, 255]);
        }
    }

    #[test]
    fn list_conversion_copies_all_bytes_across_chunk_boundaries() {
        for length in [0, 1, 63, 64, 65, 127, 128, 129, 255, 256, 257, 1024] {
            let expected = (0..length).map(|index| index as u8).collect::<Vec<_>>();
            let source = crate::ListOwner::new(List::new(
                expected
                    .iter()
                    .map(|&byte| Int::from_usize(usize::from(byte)))
                    .collect(),
            ));
            let alias = source.clone();
            // SAFETY: both aliases root the exact list and conversion returns
            // one independently owned immutable bytes object.
            unsafe {
                let converted =
                    crate::BytesOwner::from_raw(imre_bytes_list(crate::ListOwner::as_ptr(&source)));
                assert_eq!(converted.as_slice(), expected);
                assert_eq!(crate::ListOwner::strong_count(&source), 2);
                alias.0.with_mut(|values| {
                    assert_eq!(values.len(), expected.len());
                    for (value, &byte) in values.iter().zip(&expected) {
                        assert_eq!(value.as_small(), Some(i64::from(byte)));
                    }
                    if let Some(first) = values.first_mut() {
                        *first = Int::from_usize(255);
                    }
                });
                assert_eq!(converted.as_slice(), expected);
            }
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn list_conversion_rejects_invalid_words_without_changing_the_source() {
        let invalid = [
            Int::small(-1).unwrap(),
            Int::from_usize(256),
            Int::small(MIN_SMALL).unwrap(),
            Int::small(MAX_SMALL).unwrap(),
            Int::new(BigInt::from(1_u8) << 100_u32),
            Int::new(-(BigInt::from(1_u8) << 100_u32)),
        ];
        for invalid in &invalid {
            for position in [0, 1, 63, 64, 65, 127, 128] {
                let mut values = (0..129).map(|_| Int::from_usize(17)).collect::<Vec<_>>();
                values[position] = invalid.clone();
                let source = crate::ListOwner::new(List::new(values));
                // SAFETY: the source roots every exact integer while failed
                // conversion transfers only a pending exception owner.
                unsafe {
                    assert!(imre_bytes_list(crate::ListOwner::as_ptr(&source)).is_null());
                    let error = crate::ObjectOwner::from_raw(imre_error_take());
                    assert_eq!(
                        imre_exception_matches(
                            crate::ObjectOwner::as_ptr(&error),
                            Kind::ValueError as u32
                        ),
                        1
                    );
                    let message = StrOwner::from_raw(imre_exception_message(
                        crate::ObjectOwner::as_ptr(&error),
                    ));
                    assert_eq!(message.as_str(), "bytes must be in range(0, 256)");
                    source.0.with(|values| {
                        assert_eq!(values.len(), 129);
                        assert_eq!(values[position].0, invalid.0);
                        assert_eq!(values[position].big(), invalid.big());
                    });
                }
                assert_eq!(imre_error_pending(), 0);
            }
        }
    }

    #[test]
    fn standalone_bytes_repr_uses_the_escaped_size() {
        let input = vec![0; 16 * 1024];
        let mut output = String::new();
        write_repr(&mut output, &input);
        assert_eq!(output.len(), 4 * input.len() + 3);
        assert!(output.starts_with("b\x27\\x00"));
        assert!(output.ends_with("\\x00\x27"));
        assert!(output.capacity() < 128 * 1024);
    }
}
