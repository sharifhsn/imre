//! Sealed UTF-8 text and byte streams. Explicit operations report language errors;
//! final ownership cleanup only closes resources and never changes error state.
use crate::Word;

use crate::StrOwner;
use crate::os_unix::fs::MetadataExt;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd, RawFd};

use super::exceptions::{Error, Filename, Kind, Result, finish};
use super::{
    Bytes, Int, Object, Storage, StorageCell, Str, StringPart, concat_parts, fail, object,
};
mod buffered;
mod device;
mod dynamic;
mod gzip;
mod path_text;
mod random;
mod repr;
mod seekable;
mod text_memory;
mod view;
mod wrapper;
pub(crate) use seekable::Memory;
pub(super) use seekable::disk_offset;

pub(super) use buffered::decode_text_lines;

use buffered::{Input, Output};

/// Consume a character budget from decoded text without splitting a UTF-8 scalar.
/// The caller advances its byte cursor by the length of the returned slice.
pub(crate) fn text_prefix<'a>(text: &'a str, remaining: &mut usize) -> &'a str {
    let mut chars = text.char_indices();
    for _ in 0..*remaining {
        if chars.next().is_none() {
            break;
        }
        *remaining -= 1;
    }
    &text[..chars.offset()]
}

/// Append a raw read result before its caller advances the input cursor.
pub(crate) fn append_read_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.try_reserve(bytes.len())
        .map_err(|_| Error::allocation())?;
    out.extend_from_slice(bytes);
    Ok(())
}

/// Copy the available prefix up to the requested limit, including the first LF for a line.
pub(crate) fn append_read_ahead(
    out: &mut Vec<u8>,
    available: &[u8],
    limit: usize,
    line: bool,
) -> Result<usize> {
    let bytes = &available[..limit.min(available.len())];
    let count = if line {
        memchr::memchr(b'\n', bytes).map_or(bytes.len(), |i| i + 1)
    } else {
        bytes.len()
    };
    append_read_bytes(out, &bytes[..count])?;
    Ok(count)
}

pub(super) type BoxedFile = Box<FileState>;

pub(crate) struct FileState {
    fd: Option<RawFd>,
    // Closing a stream releases its descriptor, not its original I/O class.
    raw: bool,
    // Closing or detaching preserves the Python key. Only final release
    // drops this optional anchor and invalidates observing weak tables.
    weak_keys: Option<std::rc::Rc<super::records::weak::Subscriptions>>,
    stream: Option<Stream>,
    // Keep the original str, bytes or fd even after close. Explicit
    // TextIOWrapper construction has no mode, unlike open().
    name: Option<Filename>,
    mode: Option<StrOwner>,
    // A closed text wrapper still owns its encoding; StringIO has no byte codec.
    pub(super) encoding: Option<StrOwner>,
    errors: Option<StrOwner>,
    // Preserve access mode after close: binary wrong-direction errors take precedence.
    kind: FileKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Text,
    TextWrite,
    BinaryRead,
    BinaryRandom,
    GzipBinaryRead,
    Memory,
    TextMemory,
    Member,
    BinaryWrite,
}

enum Stream {
    ProcessInput,
    Standard(bool),
    Read(Input),
    Random(random::Random),
    UnreadGzip { file: File, capacity: usize },
    Write(Output),
    Memory(Memory),
    Wrapped(Box<wrapper::Wrapper>),
    Shared(view::Buffer),
    TextMemory(text_memory::TextMemory),
    Member(Box<super::zipfile::Member>),
}

impl Stream {
    /// Closes exactly once even when flushing fails. A close error takes precedence.
    fn close(self, flush_text: bool) -> io::Result<()> {
        let (file, flushed) = match self {
            // The process owns fd 0. Closing the wrapper only marks it closed.
            Self::ProcessInput => return Ok(()),
            Self::Standard(stderr) => return crate::sys::close_standard_output(stderr, flush_text),
            Self::Shared(buffer) => return buffer.close(),
            Self::Read(input) => (input.into_device(), Ok(())),
            Self::Random(file) => return file.close(),
            Self::UnreadGzip { file, .. } => (file.into(), Ok(())),
            Self::Write(writer) => writer.finish(flush_text),
            Self::Memory(_) | Self::TextMemory(_) | Self::Wrapped(_) | Self::Member(_) => {
                return Ok(());
            }
        };
        file.close().and(flushed)
    }
}

/// Close once, observing delayed I/O errors without retrying a possibly reused descriptor.
pub(super) fn close_file(file: std::fs::File) -> io::Result<()> {
    let descriptor = file.into_raw_fd();
    // SAFETY: into_raw_fd transfers our unique descriptor owner to close.
    if unsafe { libc::close(descriptor) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Drop for FileState {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            // Final release must remain infallible even during error cleanup.
            let _ = stream.close(self.kind != FileKind::BinaryWrite);
        }
    }
}

impl FileState {
    pub(super) fn weak_key(&mut self) -> std::rc::Weak<super::records::weak::Subscriptions> {
        std::rc::Rc::downgrade(self.weak_keys.get_or_insert_with(Default::default))
    }

    /// Opens an anonymous binary update stream, buffered against its own POSIX descriptor.
    pub(crate) fn temporary(directory: Option<&str>) -> Result<Self> {
        let file = super::tempdirs::anonymous_file(directory)?;
        Self::buffered_random(file)
    }

    /// Adopt an exclusively owned descriptor without reopening its pathname.
    pub(crate) fn buffered_random(file: File) -> Result<Self> {
        let fd = file.as_raw_fd();
        let capacity = crate::text_output::binary_capacity(
            file.metadata().map_err(errno_error)?.blksize().into(),
        );
        Ok(Self {
            fd: Some(fd),
            raw: false,
            weak_keys: None,
            stream: Some(Stream::Random(random::Random::new(file.into(), capacity)?)),
            name: Some(Filename::Descriptor(fd)),
            mode: None,
            encoding: None,
            errors: None,
            kind: FileKind::BinaryRandom,
        })
    }

    pub(crate) fn closed(&self) -> bool {
        match &self.stream {
            Some(Stream::Wrapped(wrapper)) => wrapper.closed().unwrap_or(true),
            Some(Stream::Shared(buffer)) => buffer.closed(),
            other => other.is_none(),
        }
    }

    pub(crate) fn fileno(&self) -> Result<RawFd> {
        if let Some(Stream::Wrapped(wrapper)) = &self.stream {
            return wrapper.fileno();
        }
        let Some(fd) = self.fd else {
            return Err(Error::new(Kind::UnsupportedOperation, "fileno"));
        };
        if self.closed() {
            Err(Error::new(Kind::ValueError, "I/O operation on closed file"))
        } else {
            Ok(fd)
        }
    }

    pub(crate) fn close(&mut self) -> io::Result<()> {
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return buffer.close();
        }
        self.stream.take().map_or(Ok(()), |stream| {
            stream.close(self.kind != FileKind::BinaryWrite)
        })
    }

    pub(super) fn communicate_stdin(&mut self, input: &[u8], close: bool) -> Result<()> {
        if self.closed() && input.is_empty() {
            return Ok(());
        }
        let Stream::Write(writer) = self.stream()? else {
            return Err(Error::new(Kind::UnsupportedOperation, "not writable"));
        };
        let flushed = writer.write(input).and_then(|()| writer.flush());
        let ignore_broken_pipe = |result: io::Result<()>| match result {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            other => other.map_err(errno_error),
        };
        ignore_broken_pipe(flushed)?;
        if close {
            ignore_broken_pipe(self.close())?;
        }
        Ok(())
    }

    pub(super) fn pipe(
        file: std::fs::File,
        read: bool,
        text: bool,
        bufsize: i32,
    ) -> Result<crate::ObjectOwner> {
        let fd = file.as_raw_fd();
        // Popen treats line buffering as a TextIOWrapper option and uses the
        // default binary buffer underneath. Binary mode also falls back to default.
        let capacity = if bufsize < 0 || bufsize == 1 {
            128 * 1024
        } else {
            bufsize as usize
        };
        let stream = if read {
            Stream::Read(Input::pipe(file, !text, capacity)?)
        } else {
            crate::initialize_io();
            Stream::Write(Output::pipe(file, capacity, text && bufsize == 1)?)
        };
        let kind = if text {
            if read {
                FileKind::Text
            } else {
                FileKind::TextWrite
            }
        } else if read {
            FileKind::BinaryRead
        } else {
            FileKind::BinaryWrite
        };
        Ok(crate::ObjectOwner::new(Object(StorageCell::new(
            Storage::File(BoxedFile::new(Self {
                fd: Some(fd),
                raw: !text && capacity == 0,
                weak_keys: None,
                name: Some(Filename::Descriptor(fd)),
                mode: None,
                encoding: text.then(|| super::literal_string("UTF-8")),
                errors: text.then(|| super::literal_string("strict")),
                stream: Some(stream),
                kind,
            })),
        ))))
    }

    fn stream(&mut self) -> Result<&mut Stream> {
        if let Some(Stream::Wrapped(wrapper)) = &self.stream {
            wrapper.check_open()?;
        }
        if let Some(Stream::Shared(buffer)) = &self.stream
            && buffer.closed()
        {
            return Err(Error::new(
                Kind::ValueError,
                "I/O operation on closed file.",
            ));
        }
        self.stream
            .as_mut()
            .ok_or_else(|| Error::new(Kind::ValueError, "I/O operation on closed file."))
    }

    /// Erased memory-stream views retain the exact class even after close.
    pub(super) fn memory_class(&self) -> Option<(&'static str, u32)> {
        match self.kind {
            FileKind::Memory => Some(("_io.BytesIO", 19)),
            FileKind::TextMemory => Some(("_io.StringIO", 20)),
            _ => None,
        }
    }

    /// A codec writer forwards missing attributes to the actual binary stream.
    pub(super) fn binary_type_name(&self) -> &'static str {
        if self.raw {
            return "_io.FileIO";
        }
        match self.kind {
            FileKind::Memory => "_io.BytesIO",
            FileKind::BinaryRead => "_io.BufferedReader",
            FileKind::BinaryRandom => "_io.BufferedRandom",
            FileKind::BinaryWrite => "_io.BufferedWriter",
            FileKind::GzipBinaryRead => "GzipFile",
            FileKind::Member => "ZipExtFile",
            FileKind::Text | FileKind::TextWrite | FileKind::TextMemory => {
                unreachable!("expected a binary stream")
            }
        }
    }

    pub(super) fn read(&mut self) -> Result<Str> {
        self.read_chars(None)
    }

    fn read_chars(&mut self, size: Option<usize>) -> Result<Str> {
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return buffer.reader(|file| file.read_chars(size));
        }
        if let Some(Stream::Wrapped(wrapper)) = &mut self.stream {
            return wrapper.read(false, size);
        }
        if self.kind == FileKind::TextMemory {
            return self.text_memory()?.read(size, false);
        }
        if matches!(self.stream, Some(Stream::ProcessInput)) {
            return match size {
                Some(limit) => crate::sys::read_input_size(limit),
                None => crate::sys::read_input(),
            };
        }
        let input = self.input()?;
        match size {
            Some(limit) => input.read_text_size(limit),
            None => input.read_text(),
        }
    }

    pub(super) fn readline(&mut self) -> Result<Str> {
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return buffer.reader(FileState::readline);
        }
        if let Some(Stream::Wrapped(wrapper)) = &mut self.stream {
            return wrapper.read(true, None);
        }
        if self.kind == FileKind::TextMemory {
            return self.text_memory()?.read(None, true);
        }
        if matches!(self.stream, Some(Stream::ProcessInput)) {
            return crate::sys::read_input_line();
        }
        self.input()?.text_line()
    }

    pub(super) fn map_line<T>(
        &mut self,
        consume: impl FnOnce(std::borrow::Cow<'_, str>) -> T,
    ) -> Result<T> {
        if matches!(self.stream, Some(Stream::ProcessInput)) {
            return crate::sys::map_input_line(|s| consume(std::borrow::Cow::Borrowed(s)));
        }
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return buffer.reader(|file| file.map_line(consume));
        }
        if self.kind == FileKind::TextMemory || matches!(self.stream, Some(Stream::Wrapped(_))) {
            return self
                .readline()
                .map(|line| consume(std::borrow::Cow::Borrowed(&line)));
        }
        self.input()?.map_text_line(consume)
    }

    fn input(&mut self) -> Result<&mut Input> {
        if self.kind == FileKind::BinaryWrite {
            return Err(Error::new(Kind::UnsupportedOperation, "read"));
        }
        let closed = if !matches!(self.kind, FileKind::Text | FileKind::TextWrite) {
            "read of closed file"
        } else {
            "I/O operation on closed file."
        };
        if let Some(Stream::UnreadGzip { file, capacity }) = self
            .stream
            .take_if(|stream| matches!(stream, Stream::UnreadGzip { .. }))
        {
            self.stream = Some(Stream::Read(Input::new(
                file,
                true,
                self.kind == FileKind::GzipBinaryRead,
                capacity,
            )));
        }
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| Error::new(Kind::ValueError, closed))?;
        let Stream::Read(file) = stream else {
            return Err(Error::new(Kind::UnsupportedOperation, "not readable"));
        };
        Ok(file)
    }

    pub(crate) fn read_size(&mut self, value: &Int) -> Result<Vec<u8>> {
        // GzipFile checks its own closed state before forwarding the argument
        // to BufferedReader. A plain BufferedWriter validates a C int first.
        if self.kind == FileKind::Member {
            self.check_member("read from closed file.")?;
            // ZipExtFile is a Python implementation: it accepts any integer, even
            // values larger than Py_ssize_t. Never reserve the requested size.
            let limit = if let Some(value) = value.as_small() {
                usize::try_from(value).ok()
            } else if value.big().sign() == num_bigint::Sign::Minus {
                None
            } else {
                Some(num_traits::ToPrimitive::to_usize(value.big().as_ref()).unwrap_or(usize::MAX))
            };
            return self.read_bytes(limit);
        }
        if self.kind == FileKind::GzipBinaryRead {
            self.stream()?;
        }
        if self.kind == FileKind::BinaryWrite {
            Self::check_writer_read_size(value)?;
            return Err(Error::new(Kind::UnsupportedOperation, "read"));
        }
        let size = super::bytes::native_size(value)?;
        if self.kind == FileKind::Memory {
            return self.read_bytes(usize::try_from(size).ok());
        }
        if size < -1 && !self.raw {
            return Err(Error::new(
                Kind::ValueError,
                "read length must be non-negative or -1",
            ));
        }
        if self.kind == FileKind::BinaryRandom {
            if size != 0 {
                self.check_random_reentry()?;
            }
            return self.read_bytes(usize::try_from(size).ok());
        }
        if size == 0 && matches!(self.stream, Some(Stream::UnreadGzip { .. })) {
            return Ok(Vec::new());
        }
        self.read_bytes(usize::try_from(size).ok())
    }

    fn read_once(&mut self, value: &Int) -> Result<Vec<u8>> {
        match self.kind {
            FileKind::Memory => return self.read_size(value),
            FileKind::BinaryWrite => {
                Self::check_writer_read_size(value)?;
                return Err(Error::new(Kind::UnsupportedOperation, "read1"));
            }
            FileKind::Member => {
                let limit = value.to_i64().map_or_else(
                    || (value.big().sign() != num_bigint::Sign::Minus).then_some(usize::MAX),
                    |n| usize::try_from(n).ok(),
                );
                self.check_member("read from closed file.")?;
                let Stream::Member(member) = self.stream()? else {
                    unreachable!()
                };
                return member.read_chunks(limit, true);
            }
            FileKind::GzipBinaryRead => {
                self.stream()?;
            }
            _ => {}
        }
        let count = value.to_i64().ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
        let limit = usize::try_from(count).ok();
        if self.kind == FileKind::BinaryRandom && count != 0 {
            self.check_random_reentry()?;
        }
        match &mut self.stream {
            Some(Stream::Random(file)) => file.read_once(limit),
            Some(Stream::ProcessInput) => {
                read_one_chunk(&mut io::stdin().lock(), limit.unwrap_or(128 * 1024))
            }
            _ => self.input()?.read_once(limit),
        }
    }

    /// BufferedWriter.read converts its count to a C int before rejecting the access mode.
    fn check_writer_read_size(value: &Int) -> Result<()> {
        value
            .to_i64()
            .and_then(|value| i32::try_from(value).ok())
            .map(|_| ())
            .ok_or_else(|| {
                Error::new(
                    Kind::OverflowError,
                    "Python int too large to convert to C int",
                )
            })
    }

    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(Stream::Standard(stderr)) = self.stream {
            return crate::sys::write_standard_bytes(stderr, bytes).map_err(errno_error);
        }
        if self.kind == FileKind::BinaryRandom {
            let Some(Stream::Random(file)) = self.stream.as_mut() else {
                return Err(Error::new(Kind::ValueError, "write to closed file"));
            };
            return file.write(bytes).map_err(errno_error);
        }
        if self.kind == FileKind::Memory {
            let Stream::Memory(memory) = self.stream()? else {
                unreachable!()
            };
            return memory.write(bytes);
        }
        if self.kind == FileKind::Member {
            return Err(Error::new(Kind::UnsupportedOperation, "write"));
        }

        if self.kind == FileKind::BinaryRead {
            return Err(Error::new(Kind::UnsupportedOperation, "write"));
        }
        if self.kind == FileKind::GzipBinaryRead {
            self.stream()?;
            return Err(Error::new(
                Kind::OSError,
                "write() on read-only GzipFile object",
            ));
        }
        let closed = if !matches!(self.kind, FileKind::Text | FileKind::TextWrite) {
            "write to closed file"
        } else {
            "I/O operation on closed file."
        };
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| Error::new(Kind::ValueError, closed))?;
        let Stream::Write(writer) = stream else {
            return Err(Error::new(Kind::UnsupportedOperation, "not writable"));
        };
        writer.write_raw(bytes).map_err(errno_error)
    }

    pub(super) fn write(&mut self, text: &str) -> Result<()> {
        self.write_with(text, || crate::sys::error_text(text))
    }

    pub(super) fn write_with(
        &mut self,
        text: &str,
        input: impl FnOnce() -> Result<StrOwner>,
    ) -> Result<()> {
        match self.stream {
            Some(Stream::Shared(ref buffer)) => {
                return buffer.access(|file| {
                    if file.kind != FileKind::BinaryWrite {
                        return Err(Error::new(Kind::UnsupportedOperation, "not writable"));
                    }
                    file.write_with(text, input)
                });
            }
            Some(Stream::Standard(false)) => {
                return crate::sys::write_stdout_with(text, false, input);
            }
            Some(Stream::Standard(true)) => return crate::sys::write_standard_stream(true, text),
            _ => {}
        }
        if let Some(Stream::Wrapped(wrapper)) = &mut self.stream {
            return wrapper.write(text, input);
        }
        if self.kind == FileKind::TextMemory {
            return self.text_memory()?.write(text);
        }
        if let Some(Stream::Write(writer)) = self.stream.as_mut() {
            return writer.write_text(text, input);
        }
        self.write_bytes(text.as_bytes())
    }

    pub(super) fn write_line(
        &mut self,
        text: &str,
        input: impl FnOnce() -> Result<StrOwner>,
    ) -> Result<()> {
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return buffer.access(|file| {
                if file.kind != FileKind::BinaryWrite {
                    return Err(Error::new(Kind::UnsupportedOperation, "not writable"));
                }
                file.write_line(text, input)
            });
        }
        if let Some(Stream::Standard(false)) = self.stream {
            return crate::sys::write_stdout_with(text, true, input);
        }
        self.write_with(text, input)?;
        self.write("\n")
    }

    pub(super) fn has_encoding(&self) -> bool {
        self.encoding.is_some()
    }

    pub(super) fn write_escaped_display(&mut self, text: &str) -> Result<()> {
        match self.stream()? {
            Stream::Standard(false) => crate::sys::write_escaped_stdout(text),
            Stream::Shared(buffer) => buffer.access(|file| file.write_escaped_display(text)),
            _ => self.write(text),
        }
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        if self.kind == FileKind::TextMemory {
            return Ok(());
        }
        if matches!(self.kind, FileKind::BinaryWrite | FileKind::BinaryRandom) && self.closed() {
            return Err(Error::new(Kind::ValueError, "flush of closed file"));
        }
        if self.kind == FileKind::BinaryWrite {
            match self.stream()? {
                Stream::Standard(stderr) => {
                    return crate::sys::flush_standard_bytes(*stderr).map_err(errno_error);
                }
                Stream::Write(writer) => return writer.flush_raw().map_err(errno_error),
                _ => {}
            }
        }
        self.flush_text()
    }

    fn flush_text(&mut self) -> Result<()> {
        match self.stream()? {
            Stream::Shared(buffer) => buffer.access(FileState::flush_text),
            Stream::Standard(stderr) => {
                crate::sys::flush_standard(*stderr).map_err(crate::objects::errno_error)
            }
            Stream::ProcessInput
            | Stream::Read(_)
            | Stream::UnreadGzip { .. }
            | Stream::Member(_)
            | Stream::Memory(_)
            | Stream::TextMemory(_) => Ok(()),
            Stream::Wrapped(wrapper) => wrapper.flush(),
            Stream::Write(writer) => writer.flush().map_err(errno_error),
            Stream::Random(file) => file.flush().map_err(errno_error),
        }
    }
}

/// Decodes a complete text stream strictly before normalizing CRLF and lone CR.
/// File reads and captured subprocess streams share these text-mode semantics.
pub(super) fn decode_utf8_text(bytes: Vec<u8>) -> Result<Str> {
    decode_text(bytes, false, false)
}

/// Combine UTF-8 validation and the search for newlines to translate.
/// Reducing fixed-size blocks lets the compiler vectorize both tests.
fn ascii_without_cr(bytes: &[u8]) -> bool {
    // Neither comparison can fail. Short-circuiting here forces a branch
    // for every byte and prevents vectorization of the outer reduction.
    let valid = |b: &u8| b.is_ascii() & (*b != b'\r');
    let (blocks, tail) = bytes.as_chunks::<64>();
    blocks
        .iter()
        .all(|block| block.iter().fold(true, |ok, byte| ok & valid(byte)))
        && tail.iter().all(valid)
}

fn decode_text(bytes: Vec<u8>, preserve_newlines: bool, backslash_replace: bool) -> Result<Str> {
    if !preserve_newlines && bytes.len() >= 64 && ascii_without_cr(&bytes) {
        // SAFETY: every byte in every block and the tail passed is_ascii().
        return Ok(Str::from(unsafe { String::from_utf8_unchecked(bytes) }));
    }
    let text = String::from_utf8(bytes).or_else(|error| {
        if backslash_replace {
            return super::codecs::Codec::Utf8 { signature: false }
                .decode(error.as_bytes(), Some("backslashreplace"));
        }
        let bounds = error.utf8_error();
        Err(match crate::BytesOwner::try_new(error.into_bytes()) {
            Ok(bytes) => super::bytes::decode_owned_error(bytes, bounds),
            Err(_) => Error::memory_error(),
        })
    })?;
    let text = if preserve_newlines {
        text
    } else {
        super::codecs::universal_newlines(text)
    };
    Ok(Str::from(text))
}

impl Storage {
    pub(super) fn file(&self) -> &FileState {
        match self {
            Self::File(file) => file,
            _ => fail("SystemError", "expected a file stream object"),
        }
    }

    pub(super) fn file_mut(&mut self) -> &mut FileState {
        match self {
            Self::File(file) => file,
            _ => fail("SystemError", "expected a file stream object"),
        }
    }
}

pub(crate) fn os_error(error: io::Error) -> Error {
    if let Some(gzip) = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<gzip::GzipError>())
    {
        return Error::new(gzip.0, gzip.to_string());
    }
    // Read::read_to_end reports a failed Vec reservation without an OS errno.
    if error.kind() == io::ErrorKind::OutOfMemory && error.raw_os_error().is_none() {
        return Error::memory_error();
    }
    Error::new(os_error_kind(error.kind()), error.to_string())
}

fn os_error_kind(kind: io::ErrorKind) -> Kind {
    match kind {
        io::ErrorKind::WouldBlock => Kind::BlockingIOError,
        io::ErrorKind::BrokenPipe => Kind::BrokenPipeError,
        io::ErrorKind::ConnectionAborted => Kind::ConnectionAbortedError,
        io::ErrorKind::ConnectionRefused => Kind::ConnectionRefusedError,
        io::ErrorKind::ConnectionReset => Kind::ConnectionResetError,
        io::ErrorKind::Interrupted => Kind::InterruptedError,
        io::ErrorKind::TimedOut => Kind::TimeoutError,
        io::ErrorKind::AlreadyExists => Kind::FileExistsError,
        io::ErrorKind::NotFound => Kind::FileNotFoundError,
        io::ErrorKind::PermissionDenied => Kind::PermissionError,
        io::ErrorKind::IsADirectory => Kind::IsADirectoryError,
        io::ErrorKind::NotADirectory => Kind::NotADirectoryError,
        _ => Kind::OSError,
    }
}

/// Format a POSIX errno without a filename, as in OSError(errno, strerror).
pub(crate) fn errno_error(error: io::Error) -> Error {
    if let Some(blocked) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<crate::BlockedWrite>())
    {
        return Error::blocked_write(blocked.errno, blocked.accepted);
    }
    errno_with_filename(error, None)
}

pub(crate) fn errno_with_filename(error: io::Error, path: Option<&str>) -> Error {
    errno_with_filenames(
        error,
        path.map(|s| super::exceptions::Filename::Str(StrOwner::new(Str::from(s)))),
        None,
    )
}

pub(super) fn errno_with_filenames(
    error: io::Error,
    first: Option<super::exceptions::Filename>,
    second: Option<super::exceptions::Filename>,
) -> Error {
    with_errno_description(error, |kind, errno, description| {
        Error::from_errno(kind, errno, description, first, second)
    })
}

fn with_errno_description(error: io::Error, build: impl FnOnce(Kind, i32, &str) -> Error) -> Error {
    let Some(errno) = error.raw_os_error() else {
        return os_error(error);
    };
    let mut buffer = [0; 512];
    // SAFETY: strerror_r writes a terminated string to this private buffer on success.
    if unsafe { libc::strerror_r(errno, buffer.as_mut_ptr(), buffer.len()) } != 0 {
        return os_error(error);
    }
    // SAFETY: the successful call initialized a terminated string.
    let description = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy();
    let kind = match errno {
        libc::EINPROGRESS | libc::EALREADY => Kind::BlockingIOError,
        libc::ECHILD => Kind::ChildProcessError,
        libc::ESRCH => Kind::ProcessLookupError,
        libc::ESHUTDOWN => Kind::BrokenPipeError,
        _ => os_error_kind(error.kind()),
    };
    build(kind, errno, &description)
}

/// Open a text wrapper and retain its codec spelling, including after close.
///
/// # Safety
/// Root the path and any non-null codec and policy. The frontend checks the codec and mode;
/// mode 4 preserves universal newlines and mode 5 reads LF-delimited lines.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_open(
    path: *const Str,
    mode: u32,
    encoding: *const Str,
) -> *const Object {
    // SAFETY: same rooted arguments, with the default strict policy.
    unsafe { imre_text_open_errors(path, mode, encoding, std::ptr::null()) }
}

/// # Safety
/// As for imre_text_open, with a rooted supported errors policy or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_open_errors(
    path: *const Str,
    mode: u32,
    encoding: *const Str,
    errors: *const Str,
) -> *const Object {
    // SAFETY: the caller retains these native strings through construction.
    let errors = unsafe { errors.as_ref() }.map_or("strict", Str::as_str);
    // SAFETY: path is rooted and encoding is either a rooted string or null.
    let (path, encoding) = unsafe { (StrOwner::acquire_word(path as Word), encoding.as_ref()) };
    let state = open_state_with_encoding(
        &path,
        mode,
        false,
        false,
        Some((encoding.map_or("UTF-8", |name| name), errors)),
    );
    finish(
        state.map(|file| crate::ObjectOwner::into_raw(file.into_object())),
        std::ptr::null(),
    )
}

/// Read encoding or errors even after close. A required attribute read on a
/// binary stream raises. A defaulted getattr selects its fallback upstream.
///
/// # Safety
/// The compiler supplies a rooted file, memory stream or codec writer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_metadata(file: *const Object, errors: u32) -> *const Str {
    // SAFETY: the caller roots the stream for both the type check and the read.
    unsafe {
        if object(file)
            .0
            .with(|s| matches!(s, Storage::CodecWriter(_)))
        {
            return if errors != 0 {
                super::codecs::writer::imre_codec_writer_errors(file)
            } else {
                super::codecs::writer::imre_codec_writer_encoding(file)
            };
        }
        object(file).0.with(|s| {
            let file = s.file();
            if !matches!(
                file.kind,
                FileKind::Text | FileKind::TextWrite | FileKind::TextMemory
            ) {
                let name = if errors != 0 { "errors" } else { "encoding" };
                return Error::new(
                    Kind::AttributeError,
                    format!(
                        "'{}' object has no attribute '{name}'",
                        file.binary_type_name()
                    ),
                )
                .returning(std::ptr::null());
            }
            (if errors != 0 {
                &file.errors
            } else {
                &file.encoding
            })
            .clone()
            .map_or(std::ptr::null(), StrOwner::into_raw)
        })
    }
}

/// Opens a binary stream in rb, wb, ab, or xb mode (0 through 3), or raw rb (4).
///
/// # Safety
/// The path must point into a live StrOwner; the compiler validates the mode and clear pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_open(path: *const Str, mode: u32) -> *const Object {
    // SAFETY: the caller keeps this string owner live throughout the call.
    let path = unsafe { StrOwner::acquire_word(path as Word) };
    finish(open(&path, mode, true, false), std::ptr::null())
}

/// Open an anonymous binary update file in the selected temporary directory.
///
/// # Safety
/// A present directory must be a rooted string for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tempfile_new(directory: *const Str) -> *const Object {
    // SAFETY: the caller retains the optional directory through creation.
    let directory = unsafe { directory.as_ref() }.map(Str::as_str);
    let result = FileState::temporary(directory)
        .map(|file| crate::ObjectOwner::into_raw(file.into_object()));
    finish(result, std::ptr::null())
}

/// Opens a gzip source without consuming a header until the first read.
///
/// # Safety
/// The path must point into a live StrOwner. The compiler passes 0 for text or 1 for binary.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_gzip_open(path: *const Str, binary: u32) -> *const Object {
    if binary > 1 {
        fail("SystemError", "invalid gzip mode");
    }
    // SAFETY: the caller keeps this string owner live throughout the call.
    let path = unsafe { StrOwner::acquire_word(path as Word) };
    finish(open(&path, 0, binary == 1, true), std::ptr::null())
}

/// The native input wrapper shares the same decoder and cursor as input().
pub(super) fn standard_input() -> crate::ObjectOwner {
    crate::ObjectOwner::new(Object(StorageCell::new(Storage::File(BoxedFile::new(
        FileState {
            fd: Some(io::stdin().as_raw_fd()),
            stream: Some(Stream::ProcessInput),
            raw: false,
            weak_keys: None,
            encoding: Some(crate::sys::standard_field(0, false)),
            errors: Some(crate::sys::standard_field(0, true)),
            kind: FileKind::Text,
            name: Some(Filename::Str(super::literal_string("<stdin>"))),
            mode: Some(super::literal_string("r")),
        },
    )))))
}

/// The original Python wrapper shares the runtime's stdout/stderr buffer, even through an alias.
pub(super) fn standard_stream(stderr: bool) -> crate::ObjectOwner {
    crate::ObjectOwner::new(Object(StorageCell::new(Storage::File(BoxedFile::new(
        FileState {
            fd: Some(if stderr {
                io::stderr().as_raw_fd()
            } else {
                io::stdout().as_raw_fd()
            }),
            stream: Some(Stream::Standard(stderr)),
            raw: false,
            weak_keys: None,
            encoding: Some(crate::sys::standard_field(
                if stderr { 2 } else { 1 },
                false,
            )),
            errors: Some(crate::sys::standard_field(if stderr { 2 } else { 1 }, true)),
            kind: FileKind::TextWrite,
            name: Some(Filename::Str(super::literal_string(if stderr {
                "<stderr>"
            } else {
                "<stdout>"
            }))),
            mode: Some(super::literal_string("w")),
        },
    )))))
}

/// Shares descriptor ownership and buffering while preserving text/binary access errors.
pub(super) fn open(path: &StrOwner, mode: u32, binary: bool, gzip: bool) -> Result<*const Object> {
    let state = open_state(path, mode, binary, gzip)?;
    Ok(crate::ObjectOwner::into_raw(crate::ObjectOwner::new(
        Object(StorageCell::new(Storage::File(BoxedFile::new(state)))),
    )))
}

fn open_state(path: &StrOwner, mode: u32, binary: bool, gzip: bool) -> Result<FileState> {
    let encoding = (!binary).then_some((if gzip { "utf-8" } else { "UTF-8" }, "strict"));
    open_state_with_encoding(path, mode, binary, gzip, encoding)
}

/// The wrapper owns its encoding and errors spellings, including after close.
fn open_state_with_encoding(
    path: &StrOwner,
    mode: u32,
    binary: bool,
    gzip: bool,
    encoding: Option<(&str, &str)>,
) -> Result<FileState> {
    // Binary open mode 4 denotes a raw reader. The file access itself is
    // read-only. Text mode 4 continues to mean preserved newlines.
    let raw = binary && !gzip && mode == 4;
    let mode = if raw { 0 } else { mode };
    let opened = open_file_with(path.as_bytes(), mode, false, |error| {
        errno_with_filenames(
            error,
            Some(super::exceptions::Filename::Str(path.clone())),
            None,
        )
    })?;
    state_from_file(path, mode, binary, gzip, encoding, raw, opened)
}

fn state_from_file(
    path: &StrOwner,
    mode: u32,
    binary: bool,
    gzip: bool,
    encoding: Option<(&str, &str)>,
    raw: bool,
    (file, metadata): (File, std::fs::Metadata),
) -> Result<FileState> {
    // CPython 3.14 bounds the device's preferred block size for buffered I/O.
    let capacity = crate::text_output::binary_capacity(metadata.blksize().into());
    let fd = file.as_raw_fd();
    let stream = match mode {
        0 if raw => Stream::Read(Input::pipe(file, true, 0)?),
        0 if gzip => Stream::UnreadGzip { file, capacity },
        0 | 4 | 5 => {
            let mut input = Input::new(file, gzip, binary, capacity);
            if !gzip && metadata.is_file() {
                input.read_size_hint = metadata.len().min(1024 * 1024) as usize;
            }
            input.set_decoding(mode, matches!(encoding, Some((_, "backslashreplace"))));
            Stream::Read(input)
        }
        _ => Stream::Write(Output::new(file, capacity, binary)?),
    };
    Ok(FileState {
        fd: Some(fd),
        raw,
        weak_keys: None,
        stream: Some(stream),
        name: Some(Filename::Str(path.clone())),
        mode: (!binary && !gzip).then(|| {
            super::literal_string(match mode {
                0 | 4 | 5 => "r",
                1 => "w",
                2 => "a",
                3 => "x",
                _ => unreachable!(),
            })
        }),
        encoding: encoding
            .map(|(name, _)| super::text::try_owned_string(name))
            .transpose()?,
        errors: encoding
            .map(|(_, policy)| super::text::try_owned_string(policy))
            .transpose()?,
        kind: match (binary, mode) {
            (false, 0 | 4 | 5) => FileKind::Text,
            (false, _) => FileKind::TextWrite,
            (true, 0) if gzip => FileKind::GzipBinaryRead,
            (true, 0) => FileKind::BinaryRead,
            (true, _) => FileKind::BinaryWrite,
        },
    })
}

/// Open a raw descriptor with the same pathname and directory errors as Python open().
pub(crate) fn open_file(path: &str, mode: u32) -> Result<(std::fs::File, std::fs::Metadata)> {
    open_file_with(path.as_bytes(), mode, false, |error| {
        errno_with_filename(error, Some(path))
    })
}

/// Translate the parsed FileIO mode into the flags passed to an opener.
pub(crate) fn file_flags(mode: u32, update: bool) -> i32 {
    let access = if update {
        libc::O_RDWR
    } else if matches!(mode, 0 | 4 | 5) {
        libc::O_RDONLY
    } else {
        libc::O_WRONLY
    };
    let create = match mode {
        0 | 4 | 5 => 0,
        1 => libc::O_CREAT | libc::O_TRUNC,
        2 => libc::O_CREAT | libc::O_APPEND,
        3 => libc::O_CREAT | libc::O_EXCL,
        _ => fail("SystemError", "invalid file mode"),
    };
    access | create | libc::O_CLOEXEC
}

/// Open on the typed caller's thread and preserve its original filename on errors.
fn open_file_with(
    path: &[u8],
    mode: u32,
    update: bool,
    path_error: impl Fn(io::Error) -> Error,
) -> Result<(File, std::fs::Metadata)> {
    super::super::initialize_io();
    let path =
        CString::new(path).map_err(|_| Error::new(Kind::ValueError, "embedded null byte"))?;
    let flags = file_flags(mode, update);
    let fd = super::os::open_at(
        &path,
        flags,
        0o666,
        libc::AT_FDCWD,
        super::stdlib::check_interrupt,
    )?
    .map_err(&path_error)?;
    prepare_file(fd, mode, path_error)
}

pub(crate) fn prepare_file(
    fd: OwnedFd,
    mode: u32,
    path_error: impl Fn(io::Error) -> Error,
) -> Result<(File, std::fs::Metadata)> {
    let mut file = File::from(fd);
    let metadata = file.metadata().map_err(errno_error)?;
    if metadata.is_dir() {
        return Err(path_error(io::Error::from_raw_os_error(libc::EISDIR)));
    }
    // FileIO starts append streams at EOF before the first write. Pipes may
    // still be opened for append even though they have no file position.
    if mode == 2
        && let Err(error) = file.seek(SeekFrom::End(0))
        && error.raw_os_error() != Some(libc::ESPIPE)
    {
        return Err(errno_error(error));
    }
    Ok((file, metadata))
}

/// A close failure takes precedence over a read or write failure, matching
/// the stream context manager used by pathlib for a whole-file operation.
fn with_path_file<T>(
    path: &str,
    mode: u32,
    binary: bool,
    operation: impl FnOnce(&mut FileState) -> Result<T>,
) -> Result<T> {
    let path = StrOwner::new(Str::from(path));
    let mut state = open_state(&path, mode, binary, false)?;
    let result = operation(&mut state);
    let closed = state.close().map_err(errno_error);
    closed.and(result)
}

pub(crate) fn read_path_text(path: &str) -> Result<Str> {
    path_text::read(path, None, None, None)
}

pub(super) fn read_path_bytes(path: &str) -> Result<Vec<u8>> {
    read_path(path, Ok)
}

fn read_path<T>(path: &str, decode: impl FnOnce(Vec<u8>) -> Result<T>) -> Result<T> {
    let (mut file, metadata) = open_file(path, 0)?;
    let mut bytes = Vec::new();
    // Path owns the descriptor until close and consumes it to EOF.
    // A regular file can fill the result directly without allocating a second
    // buffered-reader window (128 KiB even for an empty input).
    let result = if metadata.is_file() {
        file.read_to_end(&mut bytes)
            .map(|_| bytes)
            .map_err(errno_error)
    } else {
        let capacity = metadata.blksize().clamp(128 * 1024, 8 * 1024 * 1024) as usize;
        let mut input = Input::new(file, false, true, capacity);
        let result = input.read_bytes(None);
        let device::Device::File(owned) = input.into_device() else {
            unreachable!("path reader owns its file")
        };
        file = owned;
        result
    };
    let result = result.and_then(decode);
    close_file(file).map_err(errno_error).and(result)
}

pub(super) fn write_path_bytes(path: &str, bytes: &[u8]) -> Result<Word> {
    with_path_file(path, 1, true, |state| state.write_bytes(bytes))?;
    Ok(Int::from_usize(bytes.len()).into_raw())
}

/// Completes buffered output and closes the descriptor before returning the
/// character count, so a final flush error remains a catchable language error.
pub(super) fn write_path_text(path: &str, text: &str) -> Result<Word> {
    with_path_file(path, 1, false, |state| state.write(text))?;
    Ok(Int::from_usize(text.chars().count()).into_raw())
}

/// Reads raw bytes through EOF without decoding or newline conversion.
///
/// # Safety
/// Root an exact BinaryIO object; clear pending error state before the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_read(value: *const Object) -> *const Bytes {
    // SAFETY: file I/O has no callbacks and the result owns its bytes before returning.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().read_bytes(None))
    };
    finish(
        result.map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes))),
        std::ptr::null(),
    )
}

/// A single successful read may return fewer bytes than requested. Never
/// refill the rest of this request from a pipe after receiving a prefix.
fn read_one_chunk(input: &mut impl Read, size: usize) -> Result<Vec<u8>> {
    if size > crate::MAX_BYTES_LEN {
        return Err(Error::new(Kind::OverflowError, "byte string is too large"));
    }
    let mut bytes = crate::zeroed_io_buffer(size)?;
    if size > 0 {
        let used = loop {
            match input.read(&mut bytes) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                result => break result.map_err(errno_error)?,
            }
        };
        bytes.truncate(used);
        crate::compact_bytes(&mut bytes);
    }
    Ok(bytes)
}

/// # Safety
/// The caller roots a buffered binary stream and its size operand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_read_once(value: *const Object, size: usize) -> *const Bytes {
    // SAFETY: both owners remain live. No callback runs during the read.
    let result = unsafe {
        let size = Int::borrow(size);
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().read_once(&size))
    };
    finish(
        result.map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes))),
        std::ptr::null(),
    )
}

/// Reads at most a signed, index-sized count from the shared binary cursor.
///
/// # Safety
/// Root an exact BinaryIO and the canonical size integer with clear pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_read_size(value: *const Object, size: Word) -> *const Bytes {
    // SAFETY: both inputs remain rooted throughout the nonreentrant read.
    let result = unsafe {
        let size = Int::borrow(size);
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().read_size(&size))
    };
    finish(
        result.map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes))),
        std::ptr::null(),
    )
}

/// Read the original path of a binary file, including after close. The
/// callable signature alone cannot establish the layout of its receiver.
///
/// # Safety
/// The compiler supplies a rooted callable record and the unique descriptor
/// for binary readline adapters. Only that descriptor owns a one-file tuple.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_reader_name(
    callable: *const usize,
    reader_layout: *const super::records::RecordDescriptor,
) -> *const Str {
    // SAFETY: the descriptor comparison precedes every access to the bound
    // context. The caller roots both records and the stream during the read.
    let name = unsafe {
        if !std::ptr::eq(super::records::descriptor(callable), reader_layout) {
            return Error::new(
                Kind::AttributeError,
                "'function' object has no attribute '__self__'",
            )
            .returning(std::ptr::null());
        }
        let context = *callable.add(1) as *const usize;
        let stream = *context as *const Object;
        object(stream).0.with(|storage| {
            let Storage::File(file) = storage else {
                unreachable!()
            };
            file.text_name().ok_or_else(|| {
                Error::new(
                    Kind::AttributeError,
                    format!(
                        "'{}' object has no attribute 'name'",
                        file.binary_type_name()
                    ),
                )
            })
        })
    };
    finish(name.map(StrOwner::into_raw), std::ptr::null())
}

/// Reads through the next LF, retaining that byte. Empty bytes indicate EOF.
///
/// # Safety
/// Root an exact BinaryIO with clear pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_readline(value: *const Object) -> *const Bytes {
    // SAFETY: reading has no callbacks and the result is independently owned.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().read_line_bytes())
    };
    finish(
        result.map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes))),
        std::ptr::null(),
    )
}

/// Report a bytes or bytearray argument to a text writer or str to a binary
/// writer. The Python method checks its argument type before closed state,
/// except for read-only binary methods that reject every write.
///
/// # Safety
/// Root an exact file object with clear pending state. The argument was
/// already evaluated and cannot be accepted by this stream.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_write_mismatch(value: *const Object, mutable: bool) -> usize {
    // SAFETY: no callback or borrow escapes this synchronous operation.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            let file = storage.file_mut();
            let error = match file.kind {
                FileKind::TextMemory => Error::new(
                    Kind::TypeError,
                    if mutable {
                        "string argument expected, got 'bytearray'"
                    } else {
                        "string argument expected, got 'bytes'"
                    },
                ),
                FileKind::Text | FileKind::TextWrite => Error::new(
                    Kind::TypeError,
                    if mutable {
                        "write() argument must be str, not bytearray"
                    } else {
                        "write() argument must be str, not bytes"
                    },
                ),
                FileKind::BinaryRead | FileKind::Member => {
                    Error::new(Kind::UnsupportedOperation, "write")
                }
                FileKind::GzipBinaryRead => {
                    file.stream()?;
                    Error::new(Kind::OSError, "write() on read-only GzipFile object")
                }
                FileKind::Memory | FileKind::BinaryWrite | FileKind::BinaryRandom => Error::new(
                    Kind::TypeError,
                    "a bytes-like object is required, not 'str'",
                ),
            };
            Err(error)
        })
    };
    finish(result, 0)
}

/// Writes exact raw bytes and returns their count as a canonical integer.
///
/// # Safety
/// Root an exact BinaryIO object and immutable bytes; pending state must be clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_binary_write(value: *const Object, bytes: *const Bytes) -> Word {
    // SAFETY: both inputs remain rooted and file I/O cannot reenter language code.
    let result = unsafe {
        let bytes = &*bytes;
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().write_bytes(bytes))
            .map(|()| Int::from_usize(bytes.len()).into_raw())
    };
    finish(result, 0)
}

/// Checks an already rooted context manager without acquiring another owner.
///
/// # Safety
/// `value` must be rooted TextIO or BinaryIO and pending state must be clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_enter(value: *const Object) -> u32 {
    // SAFETY: the rooted storage is accessed without callbacks or escaping references.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().stream().map(|_| 1))
    };
    finish(result, 0)
}

/// Acquire a file iterator without pulling or taking ownership. In CPython
/// BytesIO.__iter__ returns self even after close. Its first read still
/// fails, as does entering the same stream as a context manager. Inspect the
/// live kind here because a BinaryIO parameter can erase the memory layout.
///
/// # Safety
/// The stream is rooted and pending state must be clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_iter_check(value: *const Object) -> u32 {
    // SAFETY: the caller roots an exact file. No borrow escapes this closure.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            let file = storage.file_mut();
            if matches!(file.kind, FileKind::Memory) {
                Ok(1)
            } else {
                file.stream().map(|_| 1)
            }
        })
    };
    finish(result, 0)
}

/// Reads to EOF using the wrapper's UTF-8 and newline policies.
///
/// # Safety
/// `value` must be rooted TextIO and pending state must be clear. Success returns
/// one owned string, including an empty string at EOF; failure returns null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_read(value: *const Object) -> *const Str {
    // SAFETY: file I/O has no callbacks; the owned result outlives storage access.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().read())
    };
    finish(
        result.map(|text| StrOwner::into_raw(StrOwner::new(text))),
        std::ptr::null(),
    )
}

/// A delegated read1 may run arbitrary Python. The wrapper driver releases
/// its stream borrow at the call boundary and validates it on resumption.
fn read_text(file: &Object, line: bool, size: Option<usize>) -> Result<Str> {
    if wrapper::has_reader(file) {
        return wrapper::read_stream(file, line, size);
    }
    // SAFETY: the rooted non-callback stream returns an independent string.
    unsafe {
        file.0.with_mut(|storage| {
            let state = storage.file_mut();
            if line {
                state.readline()
            } else {
                state.read_chars(size)
            }
        })
    }
}

/// Like FileState::map_line, allowing a user-defined read1 before consume.
/// The internal consumer may only inspect or copy its input.
pub(super) fn map_text_line<T>(
    file: &Object,
    consume: impl FnOnce(std::borrow::Cow<'_, str>) -> T,
) -> Result<T> {
    if wrapper::has_reader(file) {
        let line = wrapper::read_stream(file, true, None)?;
        return Ok(consume(std::borrow::Cow::Borrowed(&line)));
    }
    // SAFETY: neither the sealed stream nor consume runs user code.
    unsafe { file.0.with_mut(|s| s.file_mut().map_line(consume)) }
}

fn readlines(file: &Object, hint: isize) -> Result<crate::ObjectOwner> {
    // IOBase checks for a closed stream even on StringIO, whose own
    // readline() uses a slightly different diagnostic.
    // SAFETY: the open check has no callbacks and returns no storage borrow.
    unsafe { file.0.with_mut(|s| s.file_mut().stream().map(|_| ()))? };
    let mut lines = super::Words::new(3);
    let mut read = 0;
    loop {
        let line = read_text(file, true, None)?;
        if line.is_empty() {
            break;
        }
        // A positive hint stops after the first line that takes the
        // character count strictly over the limit, including newlines.
        if hint > 0 {
            read += line.chars().count();
        }
        lines
            .values
            .try_reserve(1)
            .map_err(|_| Error::allocation())?;
        let line = StrOwner::try_new(line).map_err(|_| Error::allocation())?;
        lines.values.push(StrOwner::into_raw(line) as usize);
        if hint > 0 && read > hint as usize {
            break;
        }
    }
    Ok(lines.into_object())
}

/// Read at most the requested number of decoded characters from a text stream.
///
/// # Safety
/// Root a TextIO and its canonical integer argument with clear pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_read_size(value: *const Object, size: usize) -> *const Str {
    // SAFETY: both arguments stay live through the synchronous read.
    let result = unsafe {
        let count = Int::borrow(size);
        super::bytes::native_size(&count)
            .and_then(|n| read_text(object(value), false, usize::try_from(n).ok()))
    };
    finish(
        result
            .and_then(|s| StrOwner::try_new(s).map_err(|_| Error::allocation()))
            .map(StrOwner::into_raw),
        std::ptr::null(),
    )
}

/// Reads through one universal newline, returning an owned string or empty at EOF.
///
/// # Safety
/// Root an exact TextIO with clear pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_readline(value: *const Object) -> *const Str {
    // SAFETY: the caller roots the file across any buffer callback.
    let result = read_text(unsafe { object(value) }, true, None);
    finish(
        result.map(|text| StrOwner::into_raw(StrOwner::new(text))),
        std::ptr::null(),
    )
}

/// # Safety
/// Root the text stream and the optional integer hint (zero denotes None).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_readlines(file: *const Object, hint: Word) -> *const Object {
    // SAFETY: Check the index-sized hint before accessing the rooted stream.
    let result = unsafe {
        let hint = if hint == 0 {
            Ok(0)
        } else {
            super::bytes::native_size(&Int::borrow(hint))
        };
        hint.and_then(|n| readlines(object(file), n))
    };
    finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}

#[repr(C)]
union LinePayload {
    bytes: [u8; 24],
    spilled: *const u8,
}

/// A value copy of a short UTF-8 line. Longer lines keep a normal owning
/// string handle and store its stable byte pointer in the first payload word.
#[repr(C)]
pub struct InlineLine {
    len: Word,
    payload: LinePayload,
}

// The LLVM slot is four eight-byte words with the payload starting at word one.
const _: () =
    assert!(size_of::<InlineLine>() == 32 && std::mem::offset_of!(InlineLine, payload) == 8);

/// # Safety
/// The caller roots the text file and supplies an aligned, writable InlineLine.
/// On success the returned handle owns any spilled bytes; null denotes inline
/// data. A failing read leaves the old line slot untouched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_readline_inline(
    file: *const Object,
    out: *mut InlineLine,
) -> *const Str {
    use std::borrow::Cow;
    fn capture(text: Cow<'_, str>, out: *mut InlineLine) -> *const Str {
        let len = text.len();
        let mut payload = LinePayload { bytes: [0; 24] };
        let owner = if len <= 24 {
            // SAFETY: the byte member is initialized and covers the source length.
            unsafe {
                payload.bytes[..len].copy_from_slice(text.as_bytes());
            }
            std::ptr::null()
        } else {
            let text = match text {
                Cow::Borrowed(s) => Str::new(s),
                Cow::Owned(s) => Str::from(s),
            };
            let owner = StrOwner::new(text);
            payload.spilled = owner.as_str().as_ptr();
            StrOwner::into_raw(owner)
        };
        // SAFETY: the destination is the compiler's aligned value slot.
        unsafe {
            out.write(InlineLine {
                len: len as Word,
                payload,
            });
        }
        owner
    }
    // SAFETY: the file and destination are rooted across any callback.
    let source = unsafe { object(file) };
    if wrapper::has_reader(source) {
        let result =
            wrapper::read_stream(source, true, None).map(|line| capture(Cow::Borrowed(&line), out));
        return finish(result, std::ptr::null());
    }
    // SAFETY: capture consumes the decoded bytes during this borrow. A
    // failed read never changes the destination or its previous string owner.
    let result = unsafe {
        object(file).0.with_mut(|s| {
            let file = s.file_mut();
            if file.kind == FileKind::TextMemory
                || matches!(
                    file.stream,
                    Some(Stream::ProcessInput | Stream::Shared(_) | Stream::Wrapped(_))
                )
            {
                return file.map_line(|line| capture(line, out));
            }
            let input = file.input()?;
            if let Some((len, window)) = input.short_line() {
                out.write(InlineLine {
                    len: len as Word,
                    payload: LinePayload { bytes: *window },
                });
                return Ok(std::ptr::null());
            }
            input.map_text_line(|text| capture(text, out))
        })
    };
    finish(result, std::ptr::null())
}

/// Read a private line whose consumers only strip whitespace or test for EOF.
///
/// # Safety
/// Root the text file and provide a writable length slot. Mode is the
/// compiler's strip direction. A failed read leaves the slot untouched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_readline_strip(
    file: *const Object,
    length: *mut Word,
    mode: u32,
) -> *const Str {
    use std::borrow::Cow;
    // SAFETY: copy the trimmed slice before releasing the input buffer.
    let result = unsafe {
        map_text_line(object(file), |text| {
            let trimmed = super::text::StripChars::Whitespace.strip(&text, mode != 2, mode != 1);
            let original = text.len();
            let len = trimmed.len();
            let stripped = if trimmed.as_ptr() == text.as_ptr()
                && let Cow::Owned(mut owned) = text
            {
                owned.truncate(len);
                Str::from(owned)
            } else {
                Str::new(trimmed)
            };
            let owner = StrOwner::new(stripped);
            length.write(original as Word);
            StrOwner::into_raw(owner)
        })
    };
    finish(result, std::ptr::null())
}

/// Writes UTF-8 bytes and returns a canonical Int count of Unicode characters.
///
/// # Safety
/// Both handles must be rooted with matching types and pending state clear.
/// Raw zero signals failure; a successful empty write returns tagged zero (1).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_write(value: *const Object, source: *const Str) -> Word {
    // SAFETY: the caller roots this immutable string throughout the write and count.
    let text = unsafe { &*source };
    // SAFETY: text is immutable, both handles are rooted, and no storage escapes.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            storage
                .file_mut()
                .write_with(text, || Ok(StrOwner::acquire_word(source as Word)))
        })
    };
    finish(
        result.map(|()| Int::from_usize(text.chars().count()).into_raw()),
        0,
    )
}

/// Writes exactly as `imre_text_write` when the compiler discards its return
/// value, avoiding a Unicode character-count scan. Returns 1 on success or 0
/// with a pending error, including the same closed/unwritable-file checks.
///
/// # Safety
/// Both handles must be rooted with matching types and pending state clear.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_write_discard(value: *const Object, text: *const Str) -> u32 {
    // SAFETY: file I/O cannot reenter; only the write result leaves storage access.
    let result = unsafe {
        object(value).0.with_mut(|storage| {
            storage
                .file_mut()
                .write_with(&*text, || Ok(StrOwner::acquire_word(text as Word)))
        })
    };
    finish(result.map(|()| 1), 0)
}

/// Builds the whole concatenation before checking the stream, then performs the
/// same single write as `imre_text_write_discard`, without a temporary Rc owner.
/// Returns 1 on success or 0 with a pending error; an empty result still checks
/// closed and unwritable stream state.
///
/// # Safety
/// `value` is rooted TextIO and pending is clear. The descriptor array and all
/// fragments satisfy `imre_str_concat_parts`'s lifetime and UTF-8 requirements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_write_parts(
    value: *const Object,
    parts: *const StringPart,
    count: Word,
) -> u32 {
    let count = crate::usize_of(count);
    if count != 0 {
        // SAFETY: the rooted arguments supply immutable UTF-8 fragments disjoint
        // from the private file buffer. The fast path cannot allocate, flush, or reenter.
        let buffered = unsafe {
            let parts = std::slice::from_raw_parts(parts, count);
            object(value).0.with_mut(|storage| {
                let Some(Stream::Write(writer)) = &mut storage.file_mut().stream else {
                    return false;
                };
                writer.try_write_parts(parts.iter().map(|part| part.as_str().as_bytes()))
            })
        };
        if buffered {
            return 1;
        }
    }
    // SAFETY: all fragments remain rooted and immutable through assembly.
    let text = match unsafe { concat_parts(parts, count) } {
        Ok(text) => text,
        Err(error) => return error.returning(0),
    };
    // SAFETY: the file remains rooted; no callback or storage reference escapes.
    // Assembly precedes even the stream-state check, preserving evaluation order.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().write(&text))
    };
    finish(result.map(|()| 1), 0)
}

/// # Safety
/// `value` must be rooted TextIO or BinaryIO and pending state clear. Returns 1 on success,
/// or 0 with a pending error. Flushing an open read stream is a no-op.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_flush(value: *const Object) -> u32 {
    // SAFETY: file I/O has no callbacks or escaped storage references.
    let result = unsafe {
        object(value)
            .0
            .with_mut(|storage| storage.file_mut().flush())
    };
    finish(result.map(|()| 1), 0)
}

/// # Safety
/// The caller roots the binary file. Only the immutable class flag is read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_is_raw(value: *const Object) -> u32 {
    // SAFETY: no language callbacks or file operations are needed for isinstance.
    unsafe {
        object(value)
            .0
            .with(|storage| u32::from(storage.file().raw))
    }
}

/// # Safety
/// The file stays rooted throughout this descriptor query.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_file_fileno(value: *const Object) -> Word {
    // SAFETY: only a copied integer escapes the exact file storage.
    let fd = unsafe { object(value).0.with(|s| s.file().fileno()) };
    finish(fd.map(|fd| Int::from_usize(fd as usize).into_raw()), 0)
}

/// Detaches the stream before closing, so all aliases become closed even on error.
///
/// # Safety
/// `value` must be rooted TextIO or BinaryIO and pending state clear. Returns 1 on success
/// (including repeated close), or 0 with a pending error after releasing the fd.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_close(value: *const Object) -> u32 {
    // SAFETY: the caller roots the exact file.
    finish(close_stream(unsafe { object(value) }).map(|()| 1), 0)
}

/// Detach the descriptor before closing so all existing stream aliases observe closure.
pub(super) fn close_stream(file: &Object) -> Result<()> {
    // Explicit close keeps a text wrapper attached to its closed buffer.
    // SAFETY: binary buffers cannot reference wrappers. Only the sealed
    // underlying stream can be accessed while the wrapper is borrowed.
    unsafe {
        file.0.with_mut(|storage| {
            let file = storage.file_mut();
            if let Some(Stream::Wrapped(wrapper)) = &mut file.stream {
                return wrapper.close();
            }
            file.close().map_err(errno_error)
        })
    }
}

/// # Safety
/// `value` must be rooted TextIO or BinaryIO. This infallible query is valid while
/// an error is pending and never changes pending state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_text_closed(value: *const Object) -> u32 {
    // SAFETY: this nonreentrant read returns only a copied boolean.
    unsafe {
        object(value)
            .0
            .with(|storage| u32::from(storage.file().closed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::super::exceptions::{
        imre_error_pending, imre_error_set, imre_error_take, imre_exception_matches,
        imre_exception_message, imre_exception_new,
    };
    use super::super::{imre_object_release, imre_seq_append, imre_seq_new};

    #[test]
    fn ascii_decode_requires_every_byte_to_be_ascii_and_none_to_be_cr() {
        for size in [63, 64, 65, 131] {
            let mut bytes = vec![b'\n'; size];
            for at in 0..bytes.len() {
                for byte in 0..=255 {
                    bytes[at] = byte;
                    assert_eq!(ascii_without_cr(&bytes), byte < 128 && byte != b'\r');
                }
                bytes[at] = b'\n';
            }
        }
    }

    #[test]
    fn buffer_allocation_failure_is_distinct_from_os_enomem() {
        Error::memory_error().raise();
        let empty = imre_error_take();
        // SAFETY: releasing the taken handle makes the reserved slot available again.
        unsafe { imre_object_release(empty) };
        os_error(io::Error::from(io::ErrorKind::OutOfMemory)).raise();
        let error = imre_error_take();
        // A failed reservation reuses the available, argument-free exception.
        assert_eq!(error, empty);
        // SAFETY: the second take transferred one owner.
        unsafe { imre_object_release(error) };
        os_error(io::Error::from_raw_os_error(libc::ENOMEM)).raise();
        take_error(Kind::OSError);
    }

    #[test]
    fn checked_print_keeps_the_input_in_encoding_errors() {
        use super::super::stdio::{imre_print_values, imre_sys_stdout_clear, imre_sys_stdout_set};

        let directory = Directory::new();
        let path = directory.0.join("print.txt");
        let name = path_name(&path);
        let encoding = Str::new("ascii");
        let input = StrOwner::new(Str::new("α"));
        let observer = StrOwner::downgrade(&input);
        let kinds = [1_u8, 3, 0];
        let words = [1, StrOwner::as_ptr(&input) as Word, 0];
        // SAFETY: the path and encoding stay live through open; the arguments stay rooted through print.
        unsafe {
            let path = super::super::paths::imre_path_new(StrOwner::as_ptr(&name));
            assert!(!path.is_null());
            let path = crate::ObjectOwner::from_raw(path);
            let file = super::path_text::imre_path_open_text_output(
                crate::ObjectOwner::as_ptr(&path),
                &Str::new("w"),
                &encoding as *const Str as Word,
                0,
                0,
            );
            assert!(!file.is_null());
            let file = crate::ObjectOwner::from_raw(file);
            imre_sys_stdout_set(crate::ObjectOwner::as_ptr(&file) as Word);
            imre_print_values(
                kinds.as_ptr(),
                words.as_ptr(),
                words.len() as Word,
                std::ptr::null(),
                0,
            );
            imre_sys_stdout_clear();
        }
        let error = super::super::exceptions::take_pending().unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"True ");
        drop(input);
        assert!(observer.upgrade().is_some());
        drop(error);
        assert!(observer.upgrade().is_none());
    }

    #[test]
    fn failed_sized_read_keeps_the_temporary_file_position() {
        let directory = Directory::new();
        let mut file = FileState::temporary(directory.0.to_str()).ok().unwrap();
        file.write_bytes(b"abc").ok().unwrap();
        file.seek(SeekFrom::Start(0)).ok().unwrap();
        assert_eq!(file.read_bytes(Some(1)).ok().unwrap(), b"a");
        file.read_bytes(Some(crate::MAX_BYTES_LEN))
            .unwrap_err()
            .raise();
        take_error(Kind::MemoryError);
        assert_eq!(file.tell().ok().unwrap(), 1);
        assert_eq!(file.read_bytes(None).ok().unwrap(), b"bc");
    }

    struct Directory(PathBuf);

    #[test]
    fn unlink_uses_a_directory_descriptor_and_removes_only_the_named_link() {
        use crate::os_unix::ffi::OsStrExt;
        use std::ffi::OsStr;
        let directory = Directory::new();
        let handle = File::open(&directory.0).unwrap();
        let target = directory.0.join("preserved");
        std::fs::write(&target, b"untouched").unwrap();
        let fd = Int::small(i64::from(handle.as_raw_fd())).unwrap();
        for name in ["é-link".as_bytes().to_vec(), b"raw-\xff-link".to_vec()] {
            let link = directory.0.join(OsStr::from_bytes(&name));
            let setup = crate::os_unix::fs::symlink(&target, &link);
            // APFS rejects non-UTF-8 directory entries with EILSEQ at creation.
            // Compare unlink's error with the same filesystem rather than
            // assuming that looking up such an entry also returns EILSEQ.
            let expected_errno = setup.err().map(|error| {
                assert_eq!(name, b"raw-\xff-link");
                assert_eq!(error.raw_os_error(), Some(libc::EILSEQ));
                std::fs::remove_file(&link)
                    .unwrap_err()
                    .raw_os_error()
                    .unwrap()
            });
            let name = crate::BytesOwner::new(name);
            // SAFETY: the bytes and descriptor stay rooted across unlinkat.
            unsafe {
                super::super::os::imre_os_unlink(
                    crate::BytesOwner::as_ptr(&name).cast(),
                    1,
                    fd.0,
                    0,
                )
            };
            if let Some(errno) = expected_errno {
                assert_eq!(imre_error_pending(), 1);
                // SAFETY: take transfers the exception owner; message returns its own string.
                let message = unsafe {
                    let error = crate::ObjectOwner::from_raw(imre_error_take());
                    StrOwner::from_raw(imre_exception_message(crate::ObjectOwner::as_ptr(&error)))
                };
                assert!(message.starts_with(&format!("[Errno {errno}] ")));
                assert!(message.ends_with(": b'raw-\\xff-link'"));
            } else {
                assert_eq!(imre_error_pending(), 0);
                assert_eq!(
                    link.symlink_metadata().unwrap_err().kind(),
                    io::ErrorKind::NotFound
                );
            }
        }
        assert_eq!(std::fs::read(target).unwrap(), b"untouched");
    }

    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "imre-runtime-files-{}-{}",
                crate::objects::os::process_id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn path_name(path: &std::path::Path) -> StrOwner {
        StrOwner::new(Str::from(path.to_str().unwrap()))
    }

    fn open(path: &str, mode: u32) -> crate::ObjectOwner {
        let path = StrOwner::new(Str::new(path));
        // SAFETY: the path owner stays live; this helper requires a successful open.
        let result = unsafe { imre_text_open(StrOwner::as_ptr(&path), mode, std::ptr::null()) };
        assert!(!result.is_null());
        // SAFETY: open transfers this one owned reference to the Rc.
        unsafe { crate::ObjectOwner::from_raw(result) }
    }

    fn take_error(kind: Kind) {
        assert_eq!(imre_error_pending(), 1);
        let error = imre_error_take();
        // SAFETY: take transferred the exception, which is inspected and released once.
        unsafe {
            assert_eq!(imre_exception_matches(error, kind as u32), 1);
            imre_object_release(error);
        }
        assert_eq!(imre_error_pending(), 0);
    }

    fn broken_pipe() -> crate::ObjectOwner {
        use std::net::Shutdown;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        let (_peer, writer) = UnixStream::pair().unwrap();
        // A concurrent fork can keep a pipe reader alive until exec. Shutting
        // down the writer guarantees EPIPE even while the child holds the peer.
        writer.shutdown(Shutdown::Write).unwrap();
        let file = File::from(OwnedFd::from(writer));
        crate::ObjectOwner::new(Object(StorageCell::new(Storage::File(BoxedFile::new(
            FileState {
                fd: Some(file.as_raw_fd()),
                raw: false,
                weak_keys: None,
                stream: Some(Stream::Write(Output::new(file, 8192, false).ok().unwrap())),
                kind: FileKind::TextWrite,
                name: None,
                mode: None,
                encoding: Some(crate::objects::literal_string("UTF-8")),
                errors: Some(crate::objects::literal_string("strict")),
            },
        )))))
    }

    fn member(bytes: &[u8]) -> Vec<u8> {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(bytes).unwrap();
        gzip.finish().unwrap()
    }

    #[test]
    fn mixed_text_reads_share_decoder_state_across_buffer_and_member_boundaries() {
        let directory = Directory::new();
        let path = directory.0.join("index");
        let first = "a".repeat(8191) + "\r";
        let second = "\nβ\r🦀\nlast";
        for gzip in [false, true] {
            let bytes = if gzip {
                [
                    member(first.as_bytes()),
                    vec![0; 7],
                    member(second.as_bytes()),
                    vec![0; 9],
                ]
                .concat()
            } else {
                [first.as_bytes(), second.as_bytes()].concat()
            };
            std::fs::write(&path, bytes).unwrap();
            let mut state = open_state(&path_name(&path), 0, false, gzip).ok().unwrap();
            let input = state.input().ok().unwrap();
            assert_eq!(
                input.text_line().ok().unwrap().as_str(),
                "a".repeat(8191) + "\n"
            );
            assert_eq!(input.text_line().ok().unwrap().as_str(), "β\n");
            assert_eq!(input.read_text().ok().unwrap().as_str(), "🦀\nlast");
            assert_eq!(input.text_line().ok().unwrap().as_str(), "");
        }

        // The read-ahead decoder validates the entire chunk, including bytes
        // after a newline, and retains an incomplete multibyte prefix for retry.
        let mut bytes = b"first\n".to_vec();
        bytes.resize(8191, b'a');
        bytes.extend(b"\xf0\x9f\xff");
        std::fs::write(&path, bytes).unwrap();
        let mut state = open_state(&path_name(&path), 0, false, false).ok().unwrap();
        let input = state.input().ok().unwrap();
        assert_eq!(input.text_line().ok().unwrap().as_str(), "first\n");
        for _ in 0..2 {
            input.text_line().unwrap_err().raise();
            take_error(Kind::UnicodeDecodeError);
        }
    }

    #[test]
    fn unread_gzip_keeps_the_descriptor_without_allocating_read_buffers() {
        let directory = Directory::new();
        let path = directory.0.join("data.gz");
        std::fs::write(&path, member(b"original")).unwrap();
        let mut state = open_state(&path_name(&path), 0, true, true).ok().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, member(b"replacement")).unwrap();

        state.flush().ok().unwrap();
        assert_eq!(state.read_into(&mut []).ok().unwrap(), 0);
        assert!(
            state
                .read_size(&Int::from_usize(0))
                .ok()
                .unwrap()
                .is_empty()
        );
        assert!(matches!(state.stream, Some(Stream::UnreadGzip { .. })));
        let mut prefix = [0; 3];
        assert_eq!(state.read_into(&mut prefix).ok().unwrap(), 3);
        assert_eq!(&prefix, b"ori");
        assert_eq!(state.read_size(&Int::from_usize(8)).ok().unwrap(), b"ginal");
    }

    #[test]
    fn gzip_reads_check_framing_lazily_and_accept_python_header_metadata() {
        let directory = Directory::new();
        let path = directory.0.join("data.gz");
        let mut gzip = member(b"abc\ndef");
        gzip[3] = 0xff;
        let metadata = [
            b"\x03\0abc".as_slice(),
            &vec![b'x'; 70000],
            b"\0comment\0\0\0",
        ]
        .concat();
        gzip.splice(10..10, metadata);
        std::fs::write(&path, &gzip).unwrap();
        let mut state = open_state(&path_name(&path), 0, true, true).ok().unwrap();
        let input = state.input().ok().unwrap();
        assert_eq!(input.read_bytes(Some(2)).ok().unwrap(), b"ab");
        assert_eq!(input.binary_line().ok().unwrap(), b"c\n");
        let short = input.read_bytes(Some(1024 * 1024)).ok().unwrap();
        assert_eq!(short, b"def");
        assert!(short.capacity() < 1024);
        let empty = input.read_bytes(Some(1024 * 1024)).ok().unwrap();
        assert_eq!(empty.capacity(), 0);

        let end = gzip.len();
        gzip[end - 8] ^= 1;
        std::fs::write(&path, &gzip).unwrap();
        let mut state = open_state(&path_name(&path), 0, true, true).ok().unwrap();
        let input = state.input().ok().unwrap();
        assert_eq!(input.read_bytes(Some(7)).ok().unwrap(), b"abc\ndef");
        input.read_bytes(None).unwrap_err().raise();
        take_error(Kind::BadGzipFile);

        for (bytes, kind) in [
            (b"x".to_vec(), Kind::BadGzipFile),
            (b"\x1f\x8b".to_vec(), Kind::EOFError),
            (member(b"data")[..12].to_vec(), Kind::EOFError),
            (
                b"\x1f\x8b\x08\0\0\0\0\0\0\xff\x07".to_vec(),
                Kind::ZlibError,
            ),
            // A length/distance pair before the first literal is invalid. A
            // lenient inflater would emit three zeros and accept this trailer.
            (
                b"\x1f\x8b\x08\0\0\0\0\0\0\xff\x03\x02\x00\x12\xd9\x41\xff\x03\0\0\0".to_vec(),
                Kind::ZlibError,
            ),
        ] {
            std::fs::write(&path, bytes).unwrap();
            let mut state = open_state(&path_name(&path), 0, true, true).ok().unwrap();
            let input = state.input().ok().unwrap();
            assert!(input.read_bytes(Some(0)).ok().unwrap().is_empty());
            input.read_bytes(None).unwrap_err().raise();
            take_error(kind);
        }

        // A stored DEFLATE block followed by an invalid block. The bad byte
        // lies beyond a text chunk but within a binary reader's read-ahead.
        let mut invalid = member(b"")[..10].to_vec();
        invalid.push(0);
        invalid.extend(9000u16.to_le_bytes());
        invalid.extend((!9000u16).to_le_bytes());
        invalid.resize(invalid.len() + 9000, b'a');
        invalid.push(7);
        std::fs::write(&path, invalid).unwrap();
        let mut state = open_state(&path_name(&path), 0, true, true).ok().unwrap();
        state
            .input()
            .ok()
            .unwrap()
            .read_bytes(Some(1))
            .unwrap_err()
            .raise();
        take_error(Kind::ZlibError);
    }

    #[test]
    fn closed_memory_iterator_is_acquired_before_the_read_fails() {
        let data = FileState::memory(crate::BytesOwner::new(Vec::new()));
        let handle = crate::ObjectOwner::as_ptr(&data);
        // SAFETY: data owns the stream throughout. Clear each expected error.
        unsafe {
            assert_eq!(imre_text_close(handle), 1);
            assert_eq!(imre_file_iter_check(handle), 1);
            assert_eq!(imre_text_enter(handle), 0);
            take_error(Kind::ValueError);
            assert!(imre_binary_read(handle).is_null());
            take_error(Kind::ValueError);
        }
    }

    #[test]
    fn text_reads_decode_normalize_recover_and_share_closed_state() {
        let directory = Directory::new();
        let path = directory.0.join("input");
        std::fs::write(&path, "a\r\nβ\rc\n\0tail").unwrap();
        let file = open(path.to_str().unwrap(), 0);
        let alias = file.clone();
        // SAFETY: all file and string handles remain rooted; reads transfer ownership.
        unsafe {
            assert_eq!(imre_text_enter(crate::ObjectOwner::as_ptr(&file)), 1);
            let text = StrOwner::from_raw(imre_text_read(crate::ObjectOwner::as_ptr(&file)));
            assert_eq!(text.as_str(), "a\nβ\nc\n\0tail");
            assert_eq!(
                StrOwner::from_raw(imre_text_read(crate::ObjectOwner::as_ptr(&file))).as_str(),
                ""
            );
            assert_eq!(imre_text_flush(crate::ObjectOwner::as_ptr(&file)), 1);
            assert_eq!(
                imre_text_write(crate::ObjectOwner::as_ptr(&file), &Str::new("x")),
                0
            );
            let error = imre_error_take();
            for kind in [Kind::UnsupportedOperation, Kind::OSError, Kind::ValueError] {
                assert_eq!(imre_exception_matches(error, kind as u32), 1);
            }
            imre_object_release(error);
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&file)), 1);
            drop(file);
            assert_eq!(imre_text_closed(crate::ObjectOwner::as_ptr(&alias)), 1);
            assert_eq!(imre_file_iter_check(crate::ObjectOwner::as_ptr(&alias)), 0);
            take_error(Kind::ValueError);
            assert_eq!(imre_text_enter(crate::ObjectOwner::as_ptr(&alias)), 0);
            take_error(Kind::ValueError);
            assert!(imre_text_read(crate::ObjectOwner::as_ptr(&alias)).is_null());
            take_error(Kind::ValueError);
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&alias)), 1);
        }
        std::fs::write(&path, [b'a', 0xf0, 0x9f]).unwrap();
        let invalid = open(path.to_str().unwrap(), 0);
        // SAFETY: the file remains rooted; the failed read transfers no string.
        unsafe {
            assert!(imre_text_read(crate::ObjectOwner::as_ptr(&invalid)).is_null());
            let error = imre_error_take();
            for kind in [
                Kind::UnicodeDecodeError,
                Kind::UnicodeError,
                Kind::ValueError,
            ] {
                assert_eq!(imre_exception_matches(error, kind as u32), 1);
            }
            imre_object_release(error);
            assert_eq!(
                StrOwner::from_raw(imre_text_read(crate::ObjectOwner::as_ptr(&invalid))).as_str(),
                ""
            );
        }
    }

    #[test]
    fn text_writes_count_characters_and_last_container_owner_flushes() {
        let directory = Directory::new();
        let path = directory.0.join("output");
        let file = open(path.to_str().unwrap(), 1);
        let weak = crate::ObjectOwner::downgrade(&file);
        let values = imre_seq_new(5);
        // SAFETY: all values are rooted with their declared kinds and form no cycle.
        unsafe {
            assert_eq!(
                imre_text_write(crate::ObjectOwner::as_ptr(&file), &Str::new("")),
                1
            );
            assert_eq!(
                Int(imre_text_write(
                    crate::ObjectOwner::as_ptr(&file),
                    &Str::new("é🦀\r\n")
                ))
                .as_small(),
                Some(4)
            );
            assert!(imre_text_read(crate::ObjectOwner::as_ptr(&file)).is_null());
            take_error(Kind::UnsupportedOperation);
            imre_seq_append(values, crate::ObjectOwner::as_ptr(&file) as Word, 5);
            drop(file);
            assert!(weak.upgrade().is_some());
            imre_object_release(values);
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(std::fs::read(&path).unwrap(), "é🦀\r\n".as_bytes());
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn discarded_writes_preserve_bytes_and_report_state_and_io_failures() {
        let directory = Directory::new();
        let path = directory.0.join("output");
        let file = open(path.to_str().unwrap(), 1);
        let alias = file.clone();
        let text = StrOwner::new(Str::new("partsé\0"));
        let ending = "🦀\n";
        let parts = [
            StringPart {
                data: StrOwner::as_ptr(&text).cast(),
                length: usize::MAX,
            },
            StringPart {
                data: ending.as_ptr(),
                length: ending.len(),
            },
        ];
        // SAFETY: file aliases and temporary immutable strings remain rooted for
        // each operation, and every pending failure is consumed before recovery.
        unsafe {
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&file), &Str::new("")),
                1
            );
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&file), &Str::new("é\0🦀\n")),
                1
            );
            assert_eq!(
                imre_text_write_parts(crate::ObjectOwner::as_ptr(&file), std::ptr::null(), 0),
                1
            );
            assert_eq!(
                imre_text_write_parts(
                    crate::ObjectOwner::as_ptr(&file),
                    parts.as_ptr(),
                    parts.len()
                ),
                1
            );
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&alias)), 1);
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&file), &Str::new("")),
                0
            );
            take_error(Kind::ValueError);
            assert_eq!(
                imre_text_write_parts(crate::ObjectOwner::as_ptr(&file), std::ptr::null(), 0),
                0
            );
            take_error(Kind::ValueError);
        }
        assert_eq!(
            std::fs::read(&path).unwrap(),
            "é\0🦀\npartsé\0🦀\n".as_bytes()
        );
        let readonly = open(path.to_str().unwrap(), 0);
        let full = broken_pipe();
        let unbuffered = Str::from("x".repeat(8193));
        let large_parts = [
            StringPart {
                data: unbuffered.as_ptr(),
                length: 4096,
            },
            StringPart {
                data: unbuffered[4096..].as_ptr(),
                length: 4097,
            },
        ];
        // SAFETY: each failed write leaves its rooted stream available for the
        // following recovery; a large write reaches the broken pipe immediately.
        unsafe {
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&readonly), &Str::new("")),
                0
            );
            take_error(Kind::UnsupportedOperation);
            assert_eq!(
                imre_text_write_parts(crate::ObjectOwner::as_ptr(&readonly), std::ptr::null(), 0),
                0
            );
            take_error(Kind::UnsupportedOperation);
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&full), &unbuffered),
                0
            );
            take_error(Kind::OSError);
            assert_eq!(
                imre_text_write_parts(
                    crate::ObjectOwner::as_ptr(&full),
                    large_parts.as_ptr(),
                    large_parts.len()
                ),
                0
            );
            take_error(Kind::OSError);
            assert_eq!(
                imre_text_write_discard(crate::ObjectOwner::as_ptr(&full), &Str::new("")),
                1
            );
            assert_eq!(
                imre_text_write_parts(crate::ObjectOwner::as_ptr(&full), std::ptr::null(), 0),
                1
            );
            // One assembled write bypasses the buffer on this failure. Fragmented
            // writes would leave the first 4096 bytes buffered and make close fail.
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&full)), 1);
        }
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn failed_close_closes_aliases_and_final_drop_preserves_pending() {
        let file = broken_pipe();
        // SAFETY: the file and strings stay rooted; each failure is consumed before reuse.
        unsafe {
            assert_ne!(
                imre_text_write(crate::ObjectOwner::as_ptr(&file), &Str::new("buffered")),
                0
            );
            assert_eq!(imre_text_flush(crate::ObjectOwner::as_ptr(&file)), 0);
            take_error(Kind::OSError);
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&file)), 0);
            assert_eq!(imre_text_closed(crate::ObjectOwner::as_ptr(&file)), 1);
            take_error(Kind::OSError);
            assert_eq!(imre_text_close(crate::ObjectOwner::as_ptr(&file)), 1);
            assert_eq!(
                imre_text_write(crate::ObjectOwner::as_ptr(&file), &Str::new("")),
                0
            );
            take_error(Kind::ValueError);
        }

        let dropped = broken_pipe();
        // SAFETY: the exception and file handles are rooted; pending owns an extra
        // exception reference, and both references are released exactly once.
        unsafe {
            assert_ne!(
                imre_text_write(crate::ObjectOwner::as_ptr(&dropped), &Str::new("buffered")),
                0
            );
            let error = imre_exception_new(Kind::RuntimeError as u32, std::ptr::null());
            imre_error_set(error);
            drop(dropped);
            assert_eq!(imre_error_pending(), 1);
            assert_eq!(imre_error_take(), error);
            imre_object_release(error);
            imre_object_release(error);
        }
        assert_eq!(imre_error_pending(), 0);
        let ignored_failure = broken_pipe();
        // SAFETY: the file and string remain rooted through the buffered write.
        unsafe {
            assert_ne!(
                imre_text_write(
                    crate::ObjectOwner::as_ptr(&ignored_failure),
                    &Str::new("buffered")
                ),
                0
            );
        }
        drop(ignored_failure);
        assert_eq!(imre_error_pending(), 0);
    }

    #[test]
    fn append_open_positions_existing_files_and_accepts_pipes() {
        use crate::os_unix::ffi::OsStrExt;
        use crate::os_unix::fs::OpenOptionsExt;
        use std::ffi::CString;
        use std::fs::OpenOptions;
        use std::io::Read;

        let directory = Directory::new();
        let path = directory.0.join("existing");
        std::fs::write(&path, b"before").unwrap();
        let Ok((mut writer, _)) = open_file(
            &StrOwner::try_new(Str::new(path.to_str().unwrap())).unwrap(),
            2,
        ) else {
            panic!("could not open the existing file for append");
        };
        assert_eq!(writer.stream_position().unwrap(), 6);
        writer.seek(SeekFrom::Start(0)).unwrap();
        writer.write_all(b"!").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"before!");

        let fifo = directory.0.join("fifo");
        let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: the terminated path remains live through mkfifo.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo)
            .unwrap();
        let Ok((mut writer, _)) = open_file(
            &StrOwner::try_new(Str::new(fifo.to_str().unwrap())).unwrap(),
            2,
        ) else {
            panic!("could not open the pipe for append");
        };
        writer.write_all(b"x").unwrap();
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"x");
    }

    #[test]
    fn open_reports_paths_before_publishing_a_resource() {
        let directory = Directory::new();
        let regular = directory.0.join("regular");
        std::fs::write(&regular, "").unwrap();
        for (path, kind) in [
            (
                directory.0.join("missing").to_string_lossy().into_owned(),
                Kind::FileNotFoundError,
            ),
            (
                directory.0.to_string_lossy().into_owned(),
                Kind::IsADirectoryError,
            ),
            (
                regular.join("child").to_string_lossy().into_owned(),
                Kind::NotADirectoryError,
            ),
            ("nul\0path".to_owned(), Kind::ValueError),
        ] {
            let path = StrOwner::new(Str::from(path));
            assert!(
                // SAFETY: the path is rooted; null selects the default encoding.
                unsafe { imre_text_open(StrOwner::as_ptr(&path), 0, std::ptr::null()) }.is_null()
            );
            take_error(kind);
        }
        os_error(io::ErrorKind::OutOfMemory.into()).raise();
        take_error(Kind::MemoryError);
        os_error(io::Error::from_raw_os_error(libc::ENOMEM)).raise();
        take_error(Kind::OSError);
        let denied = os_error(io::Error::from(io::ErrorKind::PermissionDenied));
        denied.raise();
        take_error(Kind::PermissionError);
    }
}
