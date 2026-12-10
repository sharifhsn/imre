//! Opaque runtime objects for networking classes, starting with the buffered
//! binary reader socket.makefile("rb") returns.

use crate::Word;
use super::{bytes, integer};
use crate::objects::exceptions::{Error, Kind, Result, finish};
use crate::objects::{Bytes, Object, Storage, StorageCell};
use std::ptr;

/// The state behind a `Type::Native` handle.
pub(crate) enum State {
    SocketFile(SocketFile),
    Decompress(super::zlib::Decompress),
    TlsContext(crate::dynamic::native_tls::NativeContext),
}

pub(crate) fn new_object(state: State) -> Result<*const Object> {
    crate::ObjectOwner::try_new(Object(StorageCell::new(Storage::Net(Box::new(state)))))
        .map(crate::ObjectOwner::into_raw)
        .map_err(|_| Error::memory_error())
}

/// A reader shares its socket: closing either leaves the other usable until both close.
pub(crate) struct SocketFile {
    socket: Option<crate::ObjectOwner>,
    pending: Vec<u8>,
    start: usize,
}

impl SocketFile {
    pub(crate) fn new(socket: crate::ObjectOwner) -> Self {
        Self {
            socket: Some(socket),
            pending: Vec::new(),
            start: 0,
        }
    }

    fn available(&self) -> &[u8] {
        &self.pending[self.start..]
    }

    fn take(&mut self, count: usize) -> Vec<u8> {
        let end = self.start + count;
        let taken = self.pending[self.start..end].to_vec();
        self.start = end;
        if self.start == self.pending.len() {
            self.pending.clear();
            self.start = 0;
        }
        taken
    }

    fn close(&mut self) {
        if let Some(socket) = self.socket.take() {
            crate::objects::socket::release_io_ref(&socket);
        }
        self.pending = Vec::new();
        self.start = 0;
    }
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        self.close();
    }
}

fn with_file<T>(file: &Object, access: impl FnOnce(&mut SocketFile) -> T) -> T {
    // SAFETY: the compiler roots an exact reader, and no closure reenters this cell.
    unsafe {
        file.0.with_mut(|storage| match storage {
            Storage::Net(state) => match &mut **state {
                State::SocketFile(file) => access(file),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        })
    }
}

fn open_socket(file: &Object, operation: &str) -> Result<crate::ObjectOwner> {
    with_file(file, |file| file.socket.clone()).ok_or_else(|| {
        Error::new(
            Kind::ValueError,
            format!("{operation} of closed file"),
        )
    })
}

/// Append one received chunk; false once the peer has finished sending.
fn fill(file: &Object, socket: &Object) -> Result<bool> {
    // The socket is read outside the reader's storage, so a signal handler or a
    // timeout leaves the buffered bytes intact.
    let chunk = crate::objects::socket::stream_recv(socket, 8192)?;
    if chunk.is_empty() {
        return Ok(false);
    }
    with_file(file, |file| {
        if file.start > 0 {
            file.pending.drain(..file.start);
            file.start = 0;
        }
        file.pending
            .try_reserve(chunk.len())
            .map_err(|_| Error::memory_error())?;
        file.pending.extend_from_slice(&chunk);
        Ok(true)
    })
}

/// read(size): exactly `size` bytes unless the stream ends; everything when negative.
fn read(file: &Object, size: i64, operation: &str) -> Result<Vec<u8>> {
    let socket = open_socket(file, operation)?;
    let wanted = usize::try_from(size).ok();
    loop {
        let buffered = with_file(file, |file| file.available().len());
        if wanted.is_some_and(|wanted| buffered >= wanted) || !fill(file, &socket)? {
            break;
        }
    }
    Ok(with_file(file, |file| {
        let buffered = file.available().len();
        file.take(wanted.map_or(buffered, |wanted| wanted.min(buffered)))
    }))
}

/// readline(size): through the next newline, at most `size` bytes when non-negative.
fn readline(file: &Object, size: i64) -> Result<Vec<u8>> {
    let socket = open_socket(file, "readline")?;
    let limit = usize::try_from(size).ok();
    let mut scanned = 0;
    loop {
        let complete = with_file(file, |file| {
            let available = file.available();
            let end = limit.map_or(available.len(), |limit| limit.min(available.len()));
            if let Some(offset) = memchr::memchr(b'\n', &available[scanned.min(end)..end]) {
                return Some(scanned.min(end) + offset + 1);
            }
            scanned = end;
            limit.is_some_and(|limit| end >= limit).then_some(end)
        });
        if let Some(length) = complete {
            return Ok(with_file(file, |file| file.take(length)));
        }
        if !fill(file, &socket)? {
            return Ok(with_file(file, |file| {
                let buffered = file.available().len();
                file.take(limit.map_or(buffered, |limit| limit.min(buffered)))
            }));
        }
    }
}

/// read1(size): buffered bytes, or the result of at most one receive.
fn read1(file: &Object, size: i64) -> Result<Vec<u8>> {
    let socket = open_socket(file, "read")?;
    if size != 0 && with_file(file, |file| file.available().is_empty()) {
        fill(file, &socket)?;
    }
    Ok(with_file(file, |file| {
        let buffered = file.available().len();
        file.take(usize::try_from(size).map_or(buffered, |size| size.min(buffered)))
    }))
}

/// peek(): the buffered bytes, after at most one receive when none are buffered.
/// Like io.BufferedReader.peek, the size is a hint and the position does not move.
fn peek(file: &Object) -> Result<Vec<u8>> {
    let socket = open_socket(file, "peek")?;
    if with_file(file, |file| file.available().is_empty()) {
        fill(file, &socket)?;
    }
    Ok(with_file(file, |file| file.available().to_vec()))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_peek(file: &Object, size: Word) -> *const Bytes {
    finish(
        integer(size, "size").and_then(|_| peek(file)).and_then(bytes),
        ptr::null(),
    )
}

/// fileno(): the descriptor of the socket this reader shares.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_fileno(file: &Object) -> Word {
    let result = with_file(file, |file| file.socket.clone())
        .ok_or_else(|| Error::new(Kind::ValueError, "I/O operation on closed file.".to_owned()))
        .and_then(|socket| crate::objects::socket::fileno(&socket))
        .map(|fd| super::integer_word(i64::from(fd)));
    finish(result, 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_read(file: &Object, size: Word) -> *const Bytes {
    finish(
        integer(size, "size")
            .and_then(|size| read(file, size, "read"))
            .and_then(bytes),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_readline(file: &Object, size: Word) -> *const Bytes {
    finish(
        integer(size, "size")
            .and_then(|size| readline(file, size))
            .and_then(bytes),
        ptr::null(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_read1(file: &Object, size: Word) -> *const Bytes {
    finish(
        integer(size, "size")
            .and_then(|size| read1(file, size))
            .and_then(bytes),
        ptr::null(),
    )
}

/// readinto(buffer) for a bytearray: fill it unless the stream ends first.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_readinto(file: &Object, buffer: &Object) -> Word {
    let result = (|| {
        // SAFETY: the rooted bytearray is not entered again during this read.
        let capacity = unsafe {
            buffer.0.with(|storage| match storage {
                Storage::ByteArray(bytes) => bytes.len(),
                _ => unreachable!(),
            })
        };
        let data = read(file, capacity as i64, "readinto")?;
        // SAFETY: no other access to the bytearray is live; the prefix exists.
        unsafe {
            buffer.0.with_mut(|storage| match storage {
                Storage::ByteArray(bytes) => {
                    let count = data.len().min(bytes.len());
                    bytes[..count].copy_from_slice(&data[..count]);
                }
                _ => unreachable!(),
            });
        }
        Ok(super::integer_word(data.len() as i64))
    })();
    finish(result, 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_close(file: &Object) {
    with_file(file, SocketFile::close);
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_closed(file: &Object) -> bool {
    with_file(file, |file| file.socket.is_none())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_file_flush(file: &Object) {
    finish(open_socket(file, "flush").map(drop), ());
}
