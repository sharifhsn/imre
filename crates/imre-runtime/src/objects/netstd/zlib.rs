//! zlib.compress, zlib.decompress and decompression objects for compiled code.
//!
//! The streams follow CPython's zlibmodule loops over the same backend the boxed
//! module uses, so the split between output, unconsumed input and unused trailing
//! data is the same.

use crate::Word;
use super::files::State;
use super::{bytes, integer};
use crate::objects::exceptions::{Error, Kind, Result, finish};
use crate::objects::{Bytes, Object, Storage};
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;
use zlib_rs::c_api::z_stream;
use zlib_rs::{DeflateConfig, DeflateFlush, InflateConfig, InflateFlush, ReturnCode, deflate, inflate};

const CHUNK: usize = 16 * 1024;

fn detail(raw: &z_stream, status: ReturnCode) -> &'static str {
    if raw.msg.is_null() {
        match status {
            ReturnCode::BufError => "incomplete or truncated stream",
            ReturnCode::DataError => "invalid input data",
            ReturnCode::StreamError => "inconsistent stream state",
            _ => "",
        }
    } else {
        // SAFETY: the backend's msg is a static NUL-terminated diagnostic string.
        unsafe { CStr::from_ptr(raw.msg) }.to_str().unwrap_or("")
    }
}

fn stream_error(raw: &z_stream, status: ReturnCode, action: &str) -> Error {
    if status == ReturnCode::MemError {
        return Error::new(Kind::MemoryError, format!("Out of memory while {action}"));
    }
    let detail = detail(raw, status);
    let separator = if detail.is_empty() { "" } else { ": " };
    Error::new(
        Kind::ZlibError,
        format!("Error {} while {action}{separator}{detail}", status as i32),
    )
}

fn grow(output: &mut Vec<u8>, limit: Option<usize>) -> Result<usize> {
    let room = limit.map_or(usize::MAX, |limit| limit - output.len());
    if output.len() == output.capacity() {
        output
            .try_reserve(CHUNK.max(output.len()).min(room))
            .map_err(|_| Error::new(Kind::MemoryError, "Unable to allocate output buffer."))?;
    }
    Ok((output.capacity() - output.len()).min(room))
}

/// An initialized inflate stream.
pub(crate) struct Inflate {
    raw: z_stream,
}

impl Inflate {
    /// `object` is true for zlib.decompressobj(), which rejects an invalid
    /// window size as an option; zlib.decompress() reports it as a stream error.
    fn new(wbits: i32, object: bool) -> Result<Self> {
        let mut raw = z_stream::default();
        match inflate::init(&mut raw, InflateConfig { window_bits: wbits }) {
            ReturnCode::Ok => Ok(Self { raw }),
            ReturnCode::MemError => Err(Error::new(
                Kind::MemoryError,
                "Can't allocate memory for decompression object",
            )),
            ReturnCode::StreamError if object => {
                Err(Error::new(Kind::ValueError, "Invalid initialization option"))
            }
            status => Err(stream_error(&raw, status, "preparing to decompress data")),
        }
    }

    fn step(
        &mut self,
        input: &[u8],
        output: &mut [MaybeUninit<u8>],
        flush: InflateFlush,
    ) -> (ReturnCode, usize, usize) {
        let count = input.len().min(u32::MAX as usize) as u32;
        let space = output.len().min(u32::MAX as usize) as u32;
        self.raw.next_in = input.as_ptr().cast_mut();
        self.raw.avail_in = count;
        self.raw.next_out = output.as_mut_ptr().cast();
        self.raw.avail_out = space;
        // SAFETY: new initialized the stream. input and output cover avail_in and
        // avail_out respectively, are disjoint, and remain live throughout the call.
        let status = unsafe {
            inflate::inflate(
                inflate::InflateStream::from_stream_mut(&mut self.raw).unwrap(),
                flush,
            )
        };
        let result = (
            status,
            (count - self.raw.avail_in) as usize,
            (space - self.raw.avail_out) as usize,
        );
        self.raw.next_in = ptr::null();
        self.raw.next_out = ptr::null_mut();
        self.raw.avail_in = 0;
        self.raw.avail_out = 0;
        result
    }

    /// Inflate until the input is used, the stream ends, or `limit` bytes are produced.
    /// Returns the output, the consumed input length and the last status.
    fn run(
        &mut self,
        input: &[u8],
        limit: Option<usize>,
        flush: InflateFlush,
    ) -> Result<(Vec<u8>, usize, ReturnCode)> {
        let mut output = Vec::new();
        let mut used = 0;
        let mut status = ReturnCode::Ok;
        loop {
            let room = grow(&mut output, limit)?;
            if room == 0 {
                break;
            }
            let length = output.len();
            let (step, consumed, produced) =
                self.step(&input[used..], &mut output.spare_capacity_mut()[..room], flush);
            used += consumed;
            // SAFETY: the stream initialized `produced` bytes of the spare capacity.
            unsafe { output.set_len(length + produced) };
            status = step;
            match step {
                ReturnCode::StreamEnd => break,
                ReturnCode::Ok | ReturnCode::BufError => {
                    let stalled = consumed == 0 && produced == 0;
                    if stalled || (produced < room && used == input.len()) {
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok((output, used, status))
    }
}

impl Drop for Inflate {
    fn drop(&mut self) {
        // SAFETY: only a successfully initialized stream reaches Drop.
        unsafe {
            inflate::end(inflate::InflateStream::from_stream_mut(&mut self.raw).unwrap());
        }
    }
}

/// The object zlib.decompressobj(wbits) returns.
pub(crate) struct Decompress {
    stream: Inflate,
    unconsumed_tail: Vec<u8>,
    unused_data: Vec<u8>,
    eof: bool,
    // flush() reached the end of the stream and released it, as CPython's
    // inflateEnd does: decompress() is a stream error from then on.
    released: bool,
}

impl Decompress {
    /// CPython's save_unconsumed_input for the input left after one call.
    ///
    /// `had_tail` says unconsumed_tail was not empty before the call. At the end
    /// of the stream the leftover joins unused_data, and CPython also stores it
    /// as the new unconsumed_tail when a tail was pending.
    fn save(&mut self, rest: &[u8], status: ReturnCode, had_tail: bool) -> Result<()> {
        let reserve = |target: &mut Vec<u8>, extra: usize| {
            target
                .try_reserve(extra)
                .map_err(|_| Error::memory_error())
        };
        if status == ReturnCode::StreamEnd {
            reserve(&mut self.unused_data, rest.len())?;
            self.unused_data.extend_from_slice(rest);
            self.eof = true;
            if !had_tail {
                self.unconsumed_tail.clear();
                return Ok(());
            }
        }
        let mut tail = Vec::new();
        reserve(&mut tail, rest.len())?;
        tail.extend_from_slice(rest);
        self.unconsumed_tail = tail;
        Ok(())
    }

    fn decompress(&mut self, data: &[u8], limit: Option<usize>) -> Result<Vec<u8>> {
        let had_tail = !self.unconsumed_tail.is_empty();
        if self.released {
            self.save(data, ReturnCode::StreamError, had_tail)?;
            return Err(Error::new(
                Kind::ZlibError,
                "Error -2 while decompressing data: inconsistent stream state",
            ));
        }
        if self.eof {
            // A finished stream consumes nothing more: later input is unused data.
            self.save(data, ReturnCode::StreamEnd, had_tail)?;
            return Ok(Vec::new());
        }
        let (output, used, status) = self.stream.run(data, limit, InflateFlush::SyncFlush)?;
        self.save(&data[used..], status, had_tail)?;
        match status {
            ReturnCode::Ok | ReturnCode::BufError | ReturnCode::StreamEnd => Ok(output),
            status => Err(stream_error(&self.stream.raw, status, "decompressing data")),
        }
    }

    fn flush(&mut self) -> Result<Vec<u8>> {
        if self.released {
            return Ok(Vec::new());
        }
        let tail = std::mem::take(&mut self.unconsumed_tail);
        let had_tail = !tail.is_empty();
        // A stream that already ended consumes nothing and ends again.
        let (output, used, status) = if self.eof {
            (Vec::new(), 0, ReturnCode::StreamEnd)
        } else {
            self.stream.run(&tail, None, InflateFlush::Finish)?
        };
        self.save(&tail[used..], status, had_tail)?;
        self.released = status == ReturnCode::StreamEnd;
        Ok(output)
    }
}

fn with_decompress<T>(object: &Object, access: impl FnOnce(&mut Decompress) -> T) -> T {
    // SAFETY: the compiler roots an exact decompression object; the closure does not reenter it.
    unsafe {
        object.0.with_mut(|storage| match storage {
            Storage::Net(state) => match &mut **state {
                State::Decompress(decompress) => access(decompress),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        })
    }
}

/// An argument CPython converts to a C int.
fn c_int_argument(word: Word) -> Result<i32> {
    integer(word, "argument")
        .ok()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C int",
            )
        })
}

fn window_bits(wbits: Word) -> Result<i32> {
    c_int_argument(wbits)
}

/// zlib.decompressobj(wbits).
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_decompressobj(wbits: Word) -> *const Object {
    let result = window_bits(wbits)
        .and_then(|wbits| Inflate::new(wbits, true))
        .and_then(|stream| {
            super::files::new_object(State::Decompress(Decompress {
                stream,
                unconsumed_tail: Vec::new(),
                unused_data: Vec::new(),
                eof: false,
                released: false,
            }))
        });
    finish(result, ptr::null())
}

/// Decompress.decompress(data, max_length): zero means no limit.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_obj_decompress(
    object: &Object,
    data: &Bytes,
    max_length: Word,
) -> *const Bytes {
    let result = (|| {
        let limit = usize::try_from(integer(max_length, "max_length")?)
            .map_err(|_| Error::new(Kind::ValueError, "max_length must be non-negative"))?;
        let limit = (limit != 0).then_some(limit);
        with_decompress(object, |decompress| decompress.decompress(data, limit)).and_then(bytes)
    })();
    finish(result, ptr::null())
}

/// Decompress.flush(length): the remaining output of the unconsumed tail.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_obj_flush(object: &Object, length: Word) -> *const Bytes {
    let result = (|| {
        if integer(length, "length")? <= 0 {
            return Err(Error::new(
                Kind::ValueError,
                "length must be greater than zero",
            ));
        }
        with_decompress(object, Decompress::flush).and_then(bytes)
    })();
    finish(result, ptr::null())
}

fn copied(data: &[u8]) -> Result<*const Bytes> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(data.len())
        .map_err(|_| Error::memory_error())?;
    copy.extend_from_slice(data);
    bytes(copy)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_obj_unconsumed_tail(object: &Object) -> *const Bytes {
    finish(
        with_decompress(object, |decompress| copied(&decompress.unconsumed_tail)),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_obj_unused_data(object: &Object) -> *const Bytes {
    finish(
        with_decompress(object, |decompress| copied(&decompress.unused_data)),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_obj_eof(object: &Object) -> bool {
    with_decompress(object, |decompress| decompress.eof)
}

/// zlib.decompress(data, wbits, bufsize) for one complete stream.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_decompress(
    data: &Bytes,
    wbits: Word,
    bufsize: Word,
) -> *const Bytes {
    let result = (|| {
        if integer(bufsize, "bufsize")? < 0 {
            return Err(Error::new(Kind::ValueError, "bufsize must be non-negative"));
        }
        let mut stream = Inflate::new(window_bits(wbits)?, false)?;
        let (output, _, status) = stream.run(data, None, InflateFlush::Finish)?;
        match status {
            ReturnCode::StreamEnd => bytes(output),
            ReturnCode::Ok => Err(stream_error(
                &stream.raw,
                ReturnCode::BufError,
                "decompressing data",
            )),
            status => Err(stream_error(&stream.raw, status, "decompressing data")),
        }
    })();
    finish(result, ptr::null())
}

/// zlib.compress(data, level, wbits) as one finished stream.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_zlib_compress(data: &Bytes, level: Word, wbits: Word) -> *const Bytes {
    let result = (|| {
        let level = c_int_argument(level)?;
        let config = DeflateConfig {
            level,
            window_bits: window_bits(wbits)?,
            ..DeflateConfig::default()
        };
        let mut raw = z_stream::default();
        match deflate::init(&mut raw, config) {
            ReturnCode::Ok => {}
            ReturnCode::MemError => {
                return Err(Error::new(
                    Kind::MemoryError,
                    "Out of memory while compressing data",
                ));
            }
            _ => return Err(Error::new(Kind::ZlibError, "Bad compression level")),
        }
        let mut output: Vec<u8> = Vec::new();
        let mut used = 0;
        let status = loop {
            let room = match grow(&mut output, None) {
                Ok(room) => room,
                Err(error) => {
                    // SAFETY: init succeeded, so the stream owns state to release once.
                    unsafe {
                        let _ = deflate::end(deflate::DeflateStream::from_stream_mut(&mut raw).unwrap());
                    }
                    return Err(error);
                }
            };
            let input = &data[used..];
            let count = input.len().min(u32::MAX as usize) as u32;
            let space = room.min(u32::MAX as usize) as u32;
            let length = output.len();
            raw.next_in = input.as_ptr().cast_mut();
            raw.avail_in = count;
            raw.next_out = output.spare_capacity_mut().as_mut_ptr().cast();
            raw.avail_out = space;
            let flush = if input.len() == count as usize {
                DeflateFlush::Finish
            } else {
                DeflateFlush::NoFlush
            };
            // SAFETY: init succeeded; the input and spare output regions are disjoint,
            // sized by avail_in and avail_out, and live throughout the call.
            let status = unsafe {
                deflate::deflate(deflate::DeflateStream::from_stream_mut(&mut raw).unwrap(), flush)
            };
            used += (count - raw.avail_in) as usize;
            // SAFETY: the stream initialized this many bytes of the spare capacity.
            unsafe { output.set_len(length + (space - raw.avail_out) as usize) };
            match status {
                ReturnCode::Ok | ReturnCode::BufError => {}
                status => break status,
            }
        };
        let failure = (status != ReturnCode::StreamEnd)
            .then(|| stream_error(&raw, status, "compressing data"));
        raw.next_in = ptr::null();
        raw.next_out = ptr::null_mut();
        // SAFETY: init succeeded, so the stream owns state to release once.
        unsafe {
            let _ = deflate::end(deflate::DeflateStream::from_stream_mut(&mut raw).unwrap());
        }
        match failure {
            Some(error) => Err(error),
            None => bytes(output),
        }
    })();
    finish(result, ptr::null())
}
