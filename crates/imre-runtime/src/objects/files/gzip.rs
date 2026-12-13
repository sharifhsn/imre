//! CPython's gzip member framing on top of flate2's streaming DEFLATE decoder.

use std::io::{self, BufRead, Read};
use std::mem::MaybeUninit;
use std::ops::Range;

use flate2::{Crc, Decompress, FlushDecompress, Status};

use super::{Bytes, Error, Kind};
use crate::BytesOwner;

const CHUNK_SIZE: usize = 128 * 1024;

#[derive(Debug)]
pub(super) struct GzipError(pub(super) Kind, String);

impl std::fmt::Display for GzipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl std::error::Error for GzipError {}

enum Phase {
    Header,
    Body { needs_input: bool },
    Trailer,
}

/// Metadata reads and DEFLATE share unread bytes across gzip members. A new
/// DEFLATE chunk starts at the current compressed position, even after a header.
struct GzipInput<'a> {
    on_header: &'a dyn Fn(u32),
    source: &'a mut dyn Read,
    block: &'a mut [u8],
    unread: &'a mut Range<usize>,
    borrowed: bool,
}

impl GzipInput<'_> {
    fn fill_block(&mut self) -> io::Result<()> {
        if self.borrowed {
            // A short return can be all that is currently available from a pipe.
            // Give those bytes to the inflater before asking the caller for more.
            if Range::is_empty(self.unread) {
                *self.unread = 0..self.source.read(&mut self.block[..CHUNK_SIZE])?;
            }
            return Ok(());
        }
        if self.unread.start + CHUNK_SIZE > self.block.len() {
            self.block.copy_within(self.unread.clone(), 0);
            *self.unread = 0..self.unread.len();
        }
        let end = self.unread.start + CHUNK_SIZE;
        while self.unread.end < end {
            match self.source.read(&mut self.block[self.unread.end..end]) {
                Ok(0) => break,
                Ok(count) => self.unread.end += count,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

impl BufRead for GzipInput<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if Range::is_empty(self.unread) {
            // Null-terminated header fields and trailer padding consume one byte
            // at a time from a supplied object, without reading into the next field.
            let n = if self.borrowed { 1 } else { CHUNK_SIZE };
            *self.unread = 0..self.source.read(&mut self.block[..n])?;
        }
        Ok(&self.block[self.unread.clone()])
    }

    fn consume(&mut self, count: usize) {
        self.unread.start += count;
    }
}

impl Read for GzipInput<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.borrowed {
            let prefix = (&self.block[self.unread.clone()]).read(out)?;
            self.consume(prefix);
            return if prefix == out.len() {
                Ok(prefix)
            } else {
                Ok(prefix + self.source.read(&mut out[prefix..])?)
            };
        }
        let count = self.fill_buf()?.read(out)?;
        self.consume(count);
        Ok(count)
    }
}

/// Gzip member decoder shared by buffered path reads and arbitrary Python sources.
pub(crate) struct GzipDecoder {
    block: Box<[u8]>,
    unread: Range<usize>,
    member: MemberDecoder,
}

struct MemberDecoder {
    decoder: Decompress,
    position: u64,
    crc: Crc,
    phase: Phase,
}

impl GzipDecoder {
    pub(crate) fn new() -> Self {
        Self {
            // Leave room to slide past small members without moving a full chunk each time.
            block: vec![0; CHUNK_SIZE + 4096].into_boxed_slice(),
            unread: 0..0,
            member: MemberDecoder {
                decoder: Decompress::new(false),
                position: 0,
                crc: Crc::new(),
                phase: Phase::Header,
            },
        }
    }

    /// Uncompressed bytes returned by successful raw reads, across all members.
    pub(crate) fn position(&self) -> u64 {
        self.member.position
    }

    pub(super) fn read_file(
        &mut self,
        source: &mut impl Read,
        out: &mut [MaybeUninit<u8>],
    ) -> io::Result<usize> {
        self.decode(source, out, false, &|_| {})
    }

    fn decode(
        &mut self,
        source: &mut dyn Read,
        out: &mut [MaybeUninit<u8>],
        borrowed: bool,
        on_header: &dyn Fn(u32),
    ) -> io::Result<usize> {
        let mut input = GzipInput {
            on_header,
            source,
            block: &mut self.block,
            unread: &mut self.unread,
            borrowed,
        };
        self.member.read(&mut input, out).map_err(|err| {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                io::Error::other(GzipError(
                    Kind::EOFError,
                    "Compressed file ended before the end-of-stream marker was reached".into(),
                ))
            } else {
                err
            }
        })
    }
}

impl MemberDecoder {
    /// Skip optional metadata without allocating in proportion to its size.
    /// Python consumes the header CRC and ignores reserved flag bits.
    fn header(&mut self, input: &mut GzipInput<'_>) -> io::Result<bool> {
        let mut magic = [0; 2];
        let mut length = input.read(&mut magic)?;
        if length == 0 {
            return Ok(false);
        }
        if length == 1 && !input.borrowed {
            length += input.read(&mut magic[1..])?;
        }
        if magic != [0x1f, 0x8b] {
            let mut message = String::from("Not a gzipped file (");
            crate::objects::write_bytes_repr(&mut message, &magic[..length]);
            message.push(')');
            return Err(io::Error::other(GzipError(Kind::BadGzipFile, message)));
        }
        let mut header = [0; 8];
        input.read_exact(&mut header)?;
        if header[0] != 8 {
            return Err(io::Error::other(GzipError(
                Kind::BadGzipFile,
                "Unknown compression method".into(),
            )));
        }
        let flags = header[1];
        if flags & 4 != 0 {
            let mut length = [0; 2];
            input.read_exact(&mut length)?;
            let length = u64::from(u16::from_le_bytes(length));
            let copied = io::copy(&mut input.by_ref().take(length), &mut io::sink())?;
            if copied != length {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        for flag in [8, 16] {
            if flags & flag != 0 {
                input.skip_until(0)?;
            }
        }
        if flags & 2 != 0 {
            input.read_exact(&mut [0; 2])?;
        }
        (input.on_header)(u32::from_le_bytes([
            header[2], header[3], header[4], header[5],
        ]));
        self.phase = Phase::Body { needs_input: true };
        Ok(true)
    }

    /// Verify a finished member when the caller requests more bytes. A caller
    /// stopping at its last result has not yet observed its checksum or trailer.
    fn trailer(&mut self, input: &mut GzipInput<'_>) -> io::Result<()> {
        let mut trailer = [0; 8];
        input.read_exact(&mut trailer)?;
        if trailer[..4] != self.crc.sum().to_le_bytes() {
            return Err(io::Error::other(GzipError(
                Kind::BadGzipFile,
                "CRC check failed".into(),
            )));
        }
        if trailer[4..] != self.crc.amount().to_le_bytes() {
            return Err(io::Error::other(GzipError(
                Kind::BadGzipFile,
                "Incorrect length of data produced".into(),
            )));
        }
        loop {
            let bytes = input.fill_buf()?;
            let padding = bytes.iter().take_while(|&&byte| byte == 0).count();
            if padding == 0 {
                break;
            }
            input.consume(padding);
        }
        self.decoder.reset(false);
        self.crc.reset();
        self.phase = Phase::Header;
        Ok(())
    }

    /// Decode one raw read, initializing only the returned prefix of the destination.
    fn read(
        &mut self,
        input: &mut GzipInput<'_>,
        out: &mut [MaybeUninit<u8>],
    ) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            match self.phase {
                Phase::Header => {
                    if !self.header(input)? {
                        return Ok(0);
                    }
                }
                Phase::Trailer => self.trailer(input)?,
                Phase::Body { needs_input } => {
                    if needs_input {
                        input.fill_block()?;
                    }
                    let compressed = &input.block[input.unread.clone()];
                    let empty = compressed.is_empty();
                    let before = (self.decoder.total_in(), self.decoder.total_out());
                    let status = self
                        .decoder
                        .decompress_uninit(compressed, out, FlushDecompress::None)
                        .map_err(|error| {
                            let detail = error.message().unwrap_or("invalid DEFLATE stream");
                            io::Error::other(GzipError(
                                Kind::ZlibError,
                                format!("Error -3 while decompressing data: {detail}"),
                            ))
                        })?;
                    let consumed = (self.decoder.total_in() - before.0) as usize;
                    let written = (self.decoder.total_out() - before.1) as usize;
                    input.consume(consumed);
                    if status == Status::StreamEnd {
                        self.phase = Phase::Trailer;
                    } else if written == 0 && consumed == 0 && (needs_input || !empty) {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    } else {
                        // A full output can leave bytes inside the inflater.
                        // Drain those before supplying another compressed chunk.
                        self.phase = Phase::Body {
                            needs_input: Range::is_empty(input.unread) && written < out.len(),
                        };
                    }
                    if written > 0 {
                        // SAFETY: total_out advanced by the initialized prefix length.
                        self.crc.update(unsafe { out[..written].assume_init_ref() });
                        self.position += written as u64;
                        return Ok(written);
                    }
                }
            }
        }
    }
}

fn decompress(mut input: &[u8]) -> Result<Bytes, Error> {
    let mut output = Bytes::new();
    if input.is_empty() {
        return Ok(output);
    }
    let mut decoder = GzipDecoder::new();
    loop {
        if output.len() == output.capacity() {
            output
                .try_reserve(8192)
                .map_err(|_| Error::memory_error())?;
        }
        let n = decoder
            .read_file(&mut input, output.spare_capacity_mut())
            .map_err(super::os_error)?;
        if n == 0 {
            return Ok(output);
        }
        // SAFETY: GzipDecoder initialized this prefix of the spare capacity.
        unsafe { output.set_len(output.len() + n) };
    }
}

/// # Safety
/// The caller roots an exact immutable byte string through the operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gzip_bytes(input: *const Bytes, compress: u32) -> *const Bytes {
    // SAFETY: input is rooted and immutable.
    let data = unsafe { &*input }.as_slice();
    let result = if compress != 0 {
        let mut output = Bytes::new();
        flate2::GzBuilder::new()
            .mtime(0)
            .operating_system(255)
            .read(data, flate2::Compression::best())
            .read_to_end(&mut output)
            .map(|_| output)
            .map_err(super::os_error)
    } else {
        decompress(data)
    };
    match result {
        Ok(output) => BytesOwner::into_raw(BytesOwner::new(output)),
        Err(error) => error.returning(std::ptr::null()),
    }
}
