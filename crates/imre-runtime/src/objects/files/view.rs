//! Exposing a text stream's binary buffer must not duplicate a descriptor,
//! reset the decoder or publish pending text. On first lookup, move both
//! layers into one owned binary file. The text facade keeps a strong link to
//! it, and raw operations bypass just the decoder and pending text.

use super::*;
use crate::ObjectOwner;
use std::io::BufRead;

pub(super) struct Buffer {
    owner: ObjectOwner,
}

impl Buffer {
    pub(super) fn closed(&self) -> bool {
        // SAFETY: the facade roots a distinct binary file which has no
        // link back to the facade. No reference escapes this observation.
        unsafe { self.owner.0.with(|storage| storage.file().closed()) }
    }

    pub(super) fn access<T>(
        &self,
        operation: impl FnOnce(&mut FileState) -> Result<T>,
    ) -> Result<T> {
        // SAFETY: only sealed I/O is performed under this borrow. The binary
        // file cannot reference the text facade or invoke Python callbacks.
        unsafe {
            self.owner.0.with_mut(|storage| {
                let file = storage.file_mut();
                file.stream()?;
                operation(file)
            })
        }
    }

    pub(super) fn reader<T>(
        &self,
        operation: impl FnOnce(&mut FileState) -> Result<T>,
    ) -> Result<T> {
        self.access(|file| {
            if file.kind == FileKind::BinaryWrite {
                return Err(Error::new(Kind::UnsupportedOperation, "not readable"));
            }
            operation(file)
        })
    }

    pub(super) fn close(&self) -> io::Result<()> {
        // SAFETY: this distinct binary file has no references to the facade.
        // Remove the physical stream before potentially failing I/O.
        let stream = unsafe {
            self.owner
                .0
                .with_mut(|storage| storage.file_mut().stream.take())
        };
        stream.map_or(Ok(()), |stream| stream.close(true))
    }
}

impl FileState {
    pub(super) fn expose_buffer(&mut self) -> Option<ObjectOwner> {
        if let Some(Stream::Shared(buffer)) = &self.stream {
            return Some(buffer.owner.clone());
        }
        let kind = match self.kind {
            FileKind::Text => match &mut self.stream {
                Some(Stream::UnreadGzip { .. }) => FileKind::GzipBinaryRead,
                Some(Stream::Read(input)) => {
                    if input.gzip() {
                        FileKind::GzipBinaryRead
                    } else {
                        FileKind::BinaryRead
                    }
                }
                _ => FileKind::BinaryRead,
            },
            FileKind::TextWrite => FileKind::BinaryWrite,
            _ => return None,
        };
        debug_assert!(!matches!(self.stream, Some(Stream::Wrapped(_))));
        let buffer = Self {
            fd: self.fd,
            raw: false,
            weak_keys: None,
            stream: self.stream.take(),
            name: self.name.clone(),
            mode: None,
            encoding: None,
            errors: None,
            kind,
        }
        .into_object();
        self.stream = Some(Stream::Shared(Buffer {
            owner: buffer.clone(),
        }));
        Some(buffer)
    }
}

/// Byte reads on stdin use the same locked Rust buffer as the text decoder.
/// Unconsumed decoded characters stay available to the text facade.
pub(super) fn stdin_bytes(limit: Option<usize>, line: bool) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(limit) = limit {
        if limit > crate::MAX_BYTES_LEN {
            return Err(Error::new(Kind::OverflowError, "byte string is too large"));
        }
        bytes
            .try_reserve_exact(limit)
            .map_err(|_| Error::new(Kind::MemoryError, "bytes allocation failed"))?;
    }
    let mut input = io::stdin()
        .lock()
        .take(limit.map_or(u64::MAX, |n| n as u64));
    if line {
        input.read_until(b'\n', &mut bytes)
    } else {
        input.read_to_end(&mut bytes)
    }
    .map_err(errno_error)?;
    if limit.is_some_and(|size| bytes.len() < size) {
        crate::compact_bytes(&mut bytes);
    }
    Ok(bytes)
}
