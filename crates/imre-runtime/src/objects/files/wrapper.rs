//! Native text views over an independently owned, aliased binary file.
//! Decoding, read-ahead and pending text belong to the wrapper, while
//! reads, writes and explicit closure always affect the original buffer.

use super::super::codecs::{Codec, StrEncoder, decode_utf8_chunk, universal_newlines};
use super::super::text::try_owned_string;
use super::super::words::{OwnedWord, WordKind};
use super::*;
use crate::ObjectOwner;

const CHUNK: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Newline {
    Universal,
    Preserve,
    Lf,
    Cr,
    CrLf,
}

impl Newline {
    fn parse(value: Option<&str>) -> Result<Self> {
        Ok(match value {
            None => Self::Universal,
            Some("") => Self::Preserve,
            Some("\n") => Self::Lf,
            Some("\r") => Self::Cr,
            Some("\r\n") => Self::CrLf,
            Some(other) => {
                return Err(Error::new(
                    Kind::ValueError,
                    format!("illegal newline value: {other}"),
                ));
            }
        })
    }

    fn end(self, text: &str) -> Option<usize> {
        match self {
            Self::Universal | Self::Lf => text.find('\n').map(|i| i + 1),
            Self::Cr => text.find('\r').map(|i| i + 1),
            Self::CrLf => text.find("\r\n").map(|i| i + 2),
            Self::Preserve => text
                .find(['\r', '\n'])
                .map(|i| i + if text[i..].starts_with("\r\n") { 2 } else { 1 }),
        }
    }
}

#[derive(Default)]
struct Decoded {
    bytes: Vec<u8>,
    text: String,
    pos: usize,
    cr: bool,
    ratio: f64,
}

impl Decoded {
    fn available(&self) -> &str {
        &self.text[self.pos..]
    }

    /// Keep incomplete code units independently of newline state. A
    /// trailing CR may be the first half of a CRLF in the next chunk.
    fn fill(
        &mut self,
        codec: &mut Codec,
        errors: &str,
        newline: Newline,
        input: &[u8],
        eof: bool,
    ) -> Result<()> {
        self.pos = 0;
        self.text.clear();
        // The binary cursor has already advanced. On a decoding failure
        // discard this chunk, retaining only the old decoder prefix.
        let mut joined = Vec::new();
        let mut bytes = if self.bytes.is_empty() {
            input
        } else {
            append_read_bytes(&mut joined, &self.bytes)?;
            append_read_bytes(&mut joined, input)?;
            &joined
        };
        if let Codec::Utf8 { signature: true } = *codec {
            let bom = b"\xef\xbb\xbf";
            if bom.starts_with(bytes) && bytes.len() < 3 {
                self.bytes.clear();
                if !eof {
                    append_read_bytes(&mut self.bytes, bytes)?;
                }
                return Ok(());
            }
            bytes = bytes.strip_prefix(bom).unwrap_or(bytes);
            *codec = Codec::Utf8 { signature: false };
        }
        let mut decoded = String::new();
        let used = match *codec {
            Codec::Utf8 { .. } => decode_utf8_chunk(&mut decoded, bytes, Some(errors), eof)?,
            Codec::Wide(format) => format.decode_text(&mut decoded, bytes, Some(errors), eof)?,
            Codec::DoubleByte(format) => {
                format.decode_chunk(&mut decoded, bytes, Some(errors), eof)?
            }
            other => {
                decoded = other.decode(bytes, Some(errors))?;
                bytes.len()
            }
        };
        self.bytes.clear();
        append_read_bytes(&mut self.bytes, &bytes[used..])?;
        if newline != Newline::Lf && newline != Newline::Cr {
            if self.cr {
                decoded.try_reserve(1).map_err(|_| Error::allocation())?;
                decoded.insert(0, '\r');
            }
            self.cr = !eof && decoded.ends_with('\r');
            if self.cr {
                decoded.pop();
            }
        }
        self.text = if newline == Newline::Universal {
            universal_newlines(decoded)
        } else {
            decoded
        };
        Ok(())
    }
}

/// A delegated buffer is the Python record itself. Reload its sealed
/// binary field for each operation so rebinding the field remains visible.
enum Buffer {
    Direct(ObjectOwner),
    Delegated {
        record: OwnedWord,
        field: usize,
        readable: bool,
        writable: bool,
        read_one: Option<ReadOne>,
    },
}

impl Buffer {
    fn file(&self) -> &Object {
        match self {
            Self::Direct(file) => file,
            Self::Delegated { record, field, .. } => {
                // SAFETY: the compiler admits only an initialized, nonnullable
                // binary pointer field of this exact record. Holding the record
                // keeps its current file live and no callback runs in this borrow.
                unsafe {
                    let slot = (record.word as *const *const Object).add(*field);
                    object(slot.read())
                }
            }
        }
    }
}

pub(super) struct Wrapper {
    buffer: Option<Buffer>,
    decoder: Codec,
    encoder: StrEncoder,
    errors: StrOwner,
    newline: Newline,
    line_buffering: bool,
    write_through: bool,
    /// A statically checked finalizer detaches instead of closing this buffer.
    detach_on_drop: bool,
    decoded: Decoded,
    pending: Vec<u8>,
}

fn closed_error() -> Error {
    Error::new(Kind::ValueError, "I/O operation on closed file.")
}

fn inspect<T>(buffer: &Object, f: impl FnOnce(&FileState) -> T) -> T {
    // SAFETY: a wrapper owns a distinct binary stream. A binary stream
    // cannot point back to a wrapper. No storage reference escapes.
    unsafe { buffer.0.with(|s| f(s.file())) }
}

fn access<T>(buffer: &Object, f: impl FnOnce(&mut FileState) -> Result<T>) -> Result<T> {
    // SAFETY: the owner stays rooted. Callers pass only sealed file operations
    // that return before invoking callbacks or accessing the same stream.
    unsafe { buffer.0.with_mut(|s| f(s.file_mut())) }
}

impl Wrapper {
    pub(super) fn detached(&self) -> bool {
        self.buffer.is_none()
    }

    fn buffer(&self) -> Result<&Object> {
        self.buffer
            .as_ref()
            .map(Buffer::file)
            .ok_or_else(|| Error::new(Kind::ValueError, "underlying buffer has been detached"))
    }

    pub(super) fn closed(&self) -> Result<bool> {
        Ok(inspect(self.buffer()?, FileState::closed))
    }

    pub(super) fn check_open(&self) -> Result<()> {
        if self.closed()? {
            Err(closed_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn fileno(&self) -> Result<RawFd> {
        inspect(self.buffer()?, FileState::fileno)
    }

    fn drain(&mut self) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let result = access(self.buffer()?, |file| file.write_bytes(&self.pending));
        self.pending.clear();
        result
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        self.check_open()?;
        self.drain()?;
        access(self.buffer()?, FileState::flush)
    }

    pub(super) fn close(&mut self) -> Result<()> {
        if self.closed()? {
            return Ok(());
        }
        // The buffer must also close when flushing fails.
        let flushed = self.flush();
        close_stream(self.buffer()?).and(flushed)
    }

    pub(super) fn write(
        &mut self,
        text: &str,
        input: impl FnOnce() -> Result<StrOwner>,
    ) -> Result<()> {
        self.check_open()?;
        let writable = match &self.buffer {
            Some(Buffer::Delegated { writable, .. }) => *writable,
            _ => inspect(self.buffer()?, FileState::writable),
        };
        if !writable {
            return Err(Error::new(Kind::UnsupportedOperation, "not writable"));
        }
        let replacement = match self.newline {
            Newline::Cr => Some("\r"),
            Newline::CrLf => Some("\r\n"),
            _ => None,
        };
        let translated = replacement
            .filter(|_| text.contains('\n'))
            .map(|n| super::path_text::output_newlines(text, n))
            .transpose()?;
        let encoder = self.encoder;
        if let Some(signature) = self.encoder.signature_mut() {
            *signature = false;
        }
        let bytes = encoder.encode(translated.as_deref().unwrap_or(text), &self.errors, || {
            if let Some(value) = &translated {
                try_owned_string(value)
            } else {
                input()
            }
        })?;
        if bytes.len() >= CHUNK {
            self.drain()?;
            access(self.buffer()?, |f| f.write_bytes(&bytes))?;
        } else {
            append_read_bytes(&mut self.pending, &bytes)?;
        }
        let flush_line = self.line_buffering && text.contains(['\n', '\r']);
        if self.write_through || flush_line || self.pending.len() >= CHUNK {
            self.drain()?;
        }
        if flush_line {
            access(self.buffer()?, FileState::flush)?;
        }
        self.decoded = Decoded::default();
        Ok(())
    }

    pub(super) fn read(&mut self, line: bool, mut limit: Option<usize>) -> Result<Str> {
        let mut result = String::new();
        if self.advance(line, &mut limit, &mut result, None)?.is_some() {
            // An enclosing sealed operation might hold an unrelated iterator
            // borrow. It cannot safely invoke arbitrary Python from here.
            return Err(Error::new(
                Kind::UnsupportedOperation,
                "nested buffer callback",
            ));
        }
        Ok(Str::from(result))
    }

    /// Consume decoded characters and sealed file reads. If a user method
    /// must be called, return its owned receiver to the unborrowed driver.
    fn advance(
        &mut self,
        line: bool,
        limit: &mut Option<usize>,
        result: &mut String,
        incoming: Option<crate::BytesOwner>,
    ) -> Result<Option<ReadRequest>> {
        self.check_open()?;
        let readable = match &self.buffer {
            Some(Buffer::Delegated { readable, .. }) => *readable,
            _ => inspect(self.buffer()?, FileState::readable),
        };
        if !readable {
            return Err(Error::new(Kind::UnsupportedOperation, "not readable"));
        }
        let mut eof = false;
        if let Some(bytes) = incoming {
            eof = self.fill_chunk(&bytes)?;
        } else {
            self.drain()?;
        }
        loop {
            let available = self.decoded.available();
            let end = if line {
                self.newline.end(available)
            } else {
                None
            };
            let chunk = &available[..end.unwrap_or(available.len())];
            let take = if let Some(remaining) = limit.as_mut() {
                super::text_prefix(chunk, remaining)
            } else {
                chunk
            };
            result
                .try_reserve(take.len())
                .map_err(|_| Error::allocation())?;
            result.push_str(take);
            self.decoded.pos += take.len();
            if *limit == Some(0) || end.is_some() || eof {
                break;
            }
            // A bounded read and readline use a single raw read per chunk.
            // An unbounded read decodes the entire remainder as a single unit.
            if !line && limit.is_none() {
                let bytes = access(self.buffer()?, |file| file.read_bytes(None))?;
                eof = true;
                self.decoded
                    .fill(&mut self.decoder, &self.errors, self.newline, &bytes, eof)?;
            } else {
                // Small reads still fetch a full chunk. Scale large read(n)
                // requests by the previous chunk's bytes per character.
                let size = if line {
                    CHUNK
                } else {
                    let n = limit.unwrap_or(0) as f64 * self.decoded.ratio.max(1.0);
                    (n as usize).clamp(CHUNK, isize::MAX as usize)
                };
                if let Some(Buffer::Delegated {
                    record,
                    read_one: Some(entry),
                    ..
                }) = &self.buffer
                {
                    return Ok(Some(ReadRequest {
                        entry: *entry,
                        record: record.clone(),
                        size,
                    }));
                }
                let bytes = access(self.buffer()?, |file| {
                    if file.raw {
                        file.read_bytes(Some(size))
                    } else {
                        file.read_once(&Int::from_usize(size))
                    }
                })?;
                eof = self.fill_chunk(&bytes)?;
            }
        }
        Ok(None)
    }

    fn fill_chunk(&mut self, bytes: &[u8]) -> Result<bool> {
        let eof = bytes.is_empty();
        self.decoded
            .fill(&mut self.decoder, &self.errors, self.newline, bytes, eof)?;
        let count = self.decoded.available().chars().count();
        self.decoded.ratio = bytes.len() as f64 / count.max(1) as f64;
        if count == 0 {
            self.decoded.ratio = 0.0;
        }
        Ok(eof && count == 0)
    }
}

/// A bound native method with one borrowed tagged integer argument. On
/// success the result is one owned bytes object. Errors use pending state.
type ReadOne = unsafe extern "C" fn(*const usize, usize) -> *const Bytes;

struct ReadRequest {
    entry: ReadOne,
    record: OwnedWord,
    size: usize,
}

impl ReadRequest {
    fn invoke(self) -> Result<crate::BytesOwner> {
        let size = Int::from_usize(self.size);
        // SAFETY: attach checked the method signature. The record and int
        // owners stay live across the call. No stream storage is borrowed.
        let bytes = unsafe { (self.entry)(self.record.word as *const usize, size.0) };
        if let Some(error) = super::super::exceptions::take_pending() {
            return Err(Error::raised(error));
        }
        // SAFETY: normal completion transfers an owned bytes result.
        Ok(unsafe { crate::BytesOwner::from_raw(bytes) })
    }
}

pub(super) fn has_reader(file: &Object) -> bool {
    inspect(file, |state| {
        matches!(
            &state.stream,
            Some(Stream::Wrapped(wrapper)) if matches!(&wrapper.buffer,
                Some(Buffer::Delegated { read_one: Some(_), .. }))
        )
    })
}

/// Read while the caller independently roots the text stream. Each step
/// releases storage before Python can reenter, close or detach the wrapper.
pub(super) fn read_stream(file: &Object, line: bool, mut limit: Option<usize>) -> Result<Str> {
    let mut result = String::new();
    let mut incoming = None;
    loop {
        let request = access(file, |state| {
            state
                .wrapper()?
                .advance(line, &mut limit, &mut result, incoming.take())
        })?;
        let Some(request) = request else {
            return Ok(Str::from(result));
        };
        incoming = Some(request.invoke()?);
    }
}

impl Drop for Wrapper {
    fn drop(&mut self) {
        if self.buffer.is_some() {
            if self.detach_on_drop {
                // Dropping the owning handle releases the buffer after the
                // final flush. Other references can still use it.
                let _ = self.flush();
            } else {
                let _ = self.close();
            }
        }
    }
}

impl FileState {
    fn readable(&self) -> bool {
        !matches!(self.kind, FileKind::BinaryWrite | FileKind::TextWrite)
    }

    fn writable(&self) -> bool {
        matches!(
            self.kind,
            FileKind::BinaryWrite
                | FileKind::BinaryRandom
                | FileKind::Memory
                | FileKind::TextWrite
                | FileKind::TextMemory
        )
    }

    fn wrapper(&mut self) -> Result<&mut Wrapper> {
        let Some(Stream::Wrapped(wrapper)) = &mut self.stream else {
            return Err(Error::new(Kind::UnsupportedOperation, "detach"));
        };
        Ok(wrapper)
    }
}

pub(super) fn wrap(
    buffer: Option<ObjectOwner>,
    encoding: Option<&str>,
    errors: Option<&str>,
    newline: Option<&str>,
    line_buffering: bool,
    write_through: bool,
    detach_on_drop: bool,
) -> Result<ObjectOwner> {
    if [encoding, errors, newline]
        .into_iter()
        .flatten()
        .any(|s| s.contains('\0'))
    {
        return Err(Error::new(Kind::ValueError, "embedded null character"));
    }
    let newline = Newline::parse(newline)?;
    let encoding = match encoding {
        None | Some("locale") => "UTF-8",
        Some(name) => name,
    };
    let errors = try_owned_string(errors.unwrap_or("strict"))?;
    let decoder = Codec::lookup(encoding)?;
    let mut encoder = StrEncoder::for_stream(encoding)?;
    let (fd, name) = if let Some(file) = &buffer {
        let (closed, fd, name) = inspect(file, |f| (f.closed(), f.fd, f.name.clone()));
        if closed {
            return Err(closed_error());
        }
        if let Some(signature) = encoder.signature_mut()
            && *signature
        {
            *signature = access(file, FileState::tell).map_or(true, |n| n == 0);
        }
        (fd, name)
    } else {
        // The proxy's ordinary Python methods run after option validation
        // and before the still-private wrapper attaches its buffer.
        (None, None)
    };
    let encoding = try_owned_string(encoding)?;
    let wrapper = Wrapper {
        buffer: buffer.map(Buffer::Direct),
        decoder,
        encoder,
        errors: errors.clone(),
        newline,
        line_buffering,
        write_through,
        detach_on_drop,
        decoded: Decoded::default(),
        pending: Vec::new(),
    };
    Ok(FileState {
        fd,
        raw: false,
        weak_keys: None,
        stream: Some(Stream::Wrapped(Box::new(wrapper))),
        name,
        mode: None,
        encoding: Some(encoding),
        errors: Some(errors),
        kind: FileKind::Text,
    }
    .into_object())
}

/// # Safety
/// The caller roots a binary stream and three optional string owners.
/// A null stream prepares a private wrapper for imre_text_wrapper_attach.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_wrapper_new(
    buffer: *const Object,
    encoding: usize,
    errors: usize,
    newline: usize,
    line_buffering: bool,
    write_through: bool,
    detach_on_drop: bool,
) -> *const Object {
    // SAFETY: each optional word is either null or an immutable rooted string.
    let (buffer, encoding, errors, newline) = unsafe {
        (
            (!buffer.is_null()).then(|| ObjectOwner::acquire_word(buffer as usize)),
            (encoding as *const Str).as_ref(),
            (errors as *const Str).as_ref(),
            (newline as *const Str).as_ref(),
        )
    };
    let result = wrap(
        buffer,
        encoding.map(Str::as_str),
        errors.map(Str::as_str),
        newline.map(Str::as_str),
        line_buffering,
        write_through,
        detach_on_drop,
    );
    finish(result.map(ObjectOwner::into_raw), std::ptr::null())
}

/// Attach only after all three ordinary Python capability calls succeed.
/// No user code runs while file state is borrowed here.
///
/// # Safety
/// `file` is a fresh prepared wrapper. The rooted, exact proxy record
/// stores an initialized BinaryIO at `field` for its entire lifetime.
/// A non-null read_one accepts the exact record and an Int, returning bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_wrapper_attach(
    file: *const Object,
    record: *const usize,
    field: usize,
    readable: bool,
    writable: bool,
    seekable: bool,
    read_one: Option<ReadOne>,
) {
    let buffer = Buffer::Delegated {
        // SAFETY: the live, compiler-checked record remains rooted by
        // the caller until the buffer acquires its own strong reference.
        record: unsafe { WordKind::new(6).acquire(record as usize) },
        field,
        readable,
        writable,
        read_one,
    };
    // SAFETY: the wrapper is private until attachment. The forwarded
    // file is binary and cannot be this text wrapper.
    let result = unsafe {
        object(file).0.with_mut(|s| {
            let state = s.file_mut();
            let raw = buffer.file();
            let (fd, name) = inspect(raw, |f| (f.fd, f.name.clone()));
            let wrapper = state.wrapper()?;
            debug_assert!(wrapper.buffer.is_none());
            if let Some(signature) = wrapper.encoder.signature_mut()
                && *signature
                && seekable
                && writable
            {
                *signature = access(raw, FileState::tell)? == 0;
            }
            wrapper.buffer = Some(buffer);
            state.fd = fd;
            state.name = name;
            Ok(())
        })
    };
    finish(result, ());
}

/// Return the actual record on buffer access and detach. Mode 0 is an
/// optional lookup, 1 a required method receiver and 2 a detachment.
///
/// # Safety
/// The caller roots a wrapper statically bound to a delegating record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_wrapper_proxy(file: *const Object, mode: u32) -> *const usize {
    // SAFETY: only sealed binary operations run during this borrow.
    let result = unsafe {
        object(file).0.with_mut(|s| {
            let wrapper = s.file_mut().wrapper()?;
            if mode == 2 {
                wrapper.flush()?;
            }
            let Some(buffer) = &wrapper.buffer else {
                if mode == 0 {
                    return Ok(std::ptr::null());
                }
                return Err(Error::new(
                    Kind::ValueError,
                    "underlying buffer has been detached",
                ));
            };
            let Buffer::Delegated { record, .. } = buffer else {
                return Err(Error::new(
                    Kind::TypeError,
                    "expected a delegated binary buffer",
                ));
            };
            let owner = record.clone();
            if mode == 2 {
                wrapper.buffer = None;
            }
            Ok(owner.into_word() as *const usize)
        })
    };
    finish(result, std::ptr::null())
}

/// # Safety
/// The caller roots a text stream. A detached or missing buffer is None.
/// Detach returns one owned handle only after a successful flush.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_wrapper_buffer(
    file: *const Object,
    detach: bool,
) -> *const Object {
    // SAFETY: sealed binary operations cannot reenter the wrapper.
    let result = unsafe {
        object(file).0.with_mut(|s| {
            let file = s.file_mut();
            if !detach && !matches!(file.stream, Some(Stream::Wrapped(_))) {
                return Ok(file.expose_buffer());
            }
            let wrapper = file.wrapper()?;
            if detach {
                wrapper.flush()?;
            }
            match &wrapper.buffer {
                Some(Buffer::Direct(file)) => {
                    let owner = file.clone();
                    if detach {
                        wrapper.buffer = None;
                    }
                    Ok(Some(owner))
                }
                None => Ok(None),
                Some(Buffer::Delegated { .. }) => Err(Error::new(
                    Kind::TypeError,
                    "expected a native binary buffer",
                )),
            }
        })
    };
    finish(
        result.map(|buffer| buffer.map_or(std::ptr::null(), ObjectOwner::into_raw)),
        std::ptr::null(),
    )
}

/// # Safety
/// The caller roots the wrapper. The word is an optional tagged integer.
/// None and negative sizes both request an unbounded read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_wrapper_read(
    file: *const Object,
    size: usize,
    line: bool,
) -> *const Str {
    let result = (|| {
        let limit = if size == 0 {
            None
        } else {
            // SAFETY: nonzero size is a rooted, tagged Int.
            let size = unsafe { Int::borrow(size) };
            usize::try_from(super::super::bytes::native_size(&size)?).ok()
        };
        // SAFETY: the caller roots the text wrapper through every callback.
        read_stream(unsafe { object(file) }, line, limit)
    })();
    finish(
        result
            .and_then(|s| StrOwner::try_new(s).map_err(|_| Error::allocation()))
            .map(StrOwner::into_raw),
        std::ptr::null(),
    )
}

/// # Safety
/// A rooted text or binary file is required. Operations 1 and 2 are
/// attributes of a text wrapper and remain valid after detach.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_query(file: *const Object, operation: u32) -> bool {
    let query = |f: &FileState| -> Result<bool> {
        if operation == 0 {
            return Ok(f.closed());
        }
        // BufferedReader.writable and BufferedWriter.readable are inherited
        // constant-false methods. They remain callable after close.
        if !f.raw
            && matches!(
                (operation, f.kind),
                (3, FileKind::BinaryWrite | FileKind::TextWrite)
                    | (4, FileKind::BinaryRead | FileKind::Text)
            )
        {
            return Ok(false);
        }
        if f.closed() {
            return Err(
                if matches!(f.kind, FileKind::Memory | FileKind::Member)
                    || (f.kind == FileKind::TextMemory && operation == 5)
                {
                    closed_error()
                } else {
                    Error::new(Kind::ValueError, "I/O operation on closed file")
                },
            );
        }
        Ok(match operation {
            3 => f.readable(),
            4 => f.writable(),
            5 => f.fd.is_some_and(|fd| {
                // SAFETY: this is a live borrowed descriptor.
                unsafe { libc::isatty(fd) == 1 }
            }),
            6 => {
                matches!(
                    f.kind,
                    FileKind::Memory
                        | FileKind::TextMemory
                        | FileKind::Member
                        | FileKind::GzipBinaryRead
                ) || f.fd.is_some_and(|fd| {
                    // SAFETY: SEEK_CUR with offset zero checks a borrowed
                    // descriptor without moving the underlying cursor.
                    unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) >= 0 }
                })
            }
            _ => unreachable!(),
        })
    };
    // SAFETY: the query copies metadata without yielding any storage references.
    let result = unsafe {
        object(file).0.with(|s| {
            let f = s.file();
            match &f.stream {
                Some(Stream::Wrapped(wrapper)) => match operation {
                    1 => Ok(wrapper.line_buffering),
                    2 => Ok(wrapper.write_through),
                    _ => inspect(wrapper.buffer()?, query),
                },
                _ => query(f),
            }
        })
    };
    finish(result, false)
}
