//! Buffered read/write windows on seekable binary files.

use super::device::Device;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use super::super::exceptions::Result;
use super::{Error, FileState, Kind, Stream, errno_error};

pub(crate) struct Random<F = Device> {
    file: F,
    pub(crate) buffer: Vec<u8>,
    // Kernel and Python positions relative to the same window. The descriptor
    // can also move through fileno(), so an absolute starting offset can go stale.
    pub(crate) raw_pos: usize,
    // An inactive window still has a raw cursor when raw.close later leaves the fd open.
    flushed_raw_pos: usize,
    pub(crate) pos: usize,
    pub(crate) read_end: usize,
    pub(crate) dirty: Option<Range<usize>>,
    truncating_name: Option<String>,
}

impl FileState {
    /// A size object's index method can call back into the same buffered stream.
    pub(crate) fn check_random_reentry(&self) -> Result<()> {
        if let Some(Stream::Random(file)) = &self.stream
            && let Some(name) = &file.truncating_name
        {
            return Err(Error::new(
                Kind::RuntimeError,
                format!("reentrant call inside <_io.BufferedRandom name={name}>"),
            ));
        }
        Ok(())
    }
}

impl<F> Random<F> {}

impl<F: Read + Write + Seek> Random<F> {
    pub(crate) fn new(file: F, capacity: usize) -> Result<Self> {
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(capacity)
            .map_err(|_| Error::allocation())?;
        buffer.resize(capacity, 0);
        Ok(Self {
            file,
            buffer,
            raw_pos: 0,
            flushed_raw_pos: 0,
            pos: 0,
            read_end: 0,
            dirty: None,
            truncating_name: None,
        })
    }

    pub(crate) fn tell(&mut self) -> io::Result<u64> {
        let raw = self.file.stream_position()?;
        Ok(raw.saturating_add_signed(self.pos as i64 - self.raw_pos as i64))
    }

    pub(crate) fn reset(&mut self) {
        self.flushed_raw_pos = 0;
        self.raw_pos = 0;
        self.pos = 0;
        self.read_end = 0;
        self.dirty = None;
    }

    fn write_back(&mut self) -> io::Result<()> {
        if let Some(span) = &mut self.dirty {
            if self.raw_pos != span.start {
                self.file
                    .seek(SeekFrom::Current(span.start as i64 - self.raw_pos as i64))?;
                self.raw_pos = span.start;
            }
            while span.start < span.end {
                match self.file.write(&self.buffer[span.clone()]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(count) => {
                        span.start += count;
                        self.raw_pos += count;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            self.dirty = None;
        }
        Ok(())
    }

    /// Flush pending edits and leave the descriptor at the caller's logical position.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        let active = self.dirty.is_some() || self.read_end != 0;
        self.write_back()?;
        let flushed_raw_pos = if active {
            self.raw_pos
        } else {
            self.flushed_raw_pos
        };
        if self.raw_pos != self.pos {
            self.file
                .seek(SeekFrom::Current(self.pos as i64 - self.raw_pos as i64))?;
        }
        self.reset();
        self.flushed_raw_pos = flushed_raw_pos;
        Ok(())
    }

    pub(crate) fn seek(&mut self, at: SeekFrom) -> io::Result<u64> {
        // A move within read-ahead leaves the descriptor and pending writes alone.
        if self.pos < self.read_end {
            let raw = self.file.stream_position()?;
            let start = i128::from(raw) - self.raw_pos as i128;
            let pos = match at {
                SeekFrom::Start(n) => Some(i128::from(n) - start),
                SeekFrom::Current(n) => Some(self.pos as i128 + i128::from(n)),
                SeekFrom::End(_) => None,
            };
            if let Some(pos) = pos.filter(|pos| (0..=self.read_end as i128).contains(pos)) {
                self.pos = pos as usize;
                return Ok(raw.saturating_add_signed(self.pos as i64 - self.raw_pos as i64));
            }
        }
        self.seek_raw(|raw, adjustment| {
            let at = match at {
                SeekFrom::Current(n) => SeekFrom::Current(
                    n.checked_add(adjustment)
                        .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?,
                ),
                other => other,
            };
            raw.seek(at)
        })
    }

    /// A failed raw seek leaves unread bytes available at the logical cursor.
    pub(crate) fn seek_raw(
        &mut self,
        seek: impl FnOnce(&mut F, i64) -> io::Result<u64>,
    ) -> io::Result<u64> {
        self.write_back()?;
        // Appending may have moved the descriptor while writing the dirty bytes.
        let adjustment = self.pos as i64 - self.raw_pos as i64;
        let position = seek(&mut self.file, adjustment)?;
        self.reset();
        Ok(position)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.dirty.is_none() && self.read_end == 0 {
            self.flushed_raw_pos = 0;
        }
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > self.buffer.len() - self.pos {
            self.flush()?;
            if bytes.len() > self.buffer.len() {
                self.file.write_all(bytes)?;
                self.flushed_raw_pos = 0;
                return Ok(());
            }
        }
        let end = self.pos + bytes.len();
        self.buffer[self.pos..end].copy_from_slice(bytes);
        let span = self.dirty.get_or_insert(self.pos..end);
        span.start = span.start.min(self.pos);
        span.end = span.end.max(end);
        self.pos = end;
        if self.read_end != 0 {
            self.read_end = self.read_end.max(end);
        }
        Ok(())
    }

    pub(crate) fn read_bytes(&mut self, limit: Option<usize>) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        if let Some(size) = limit {
            if size > crate::MAX_BYTES_LEN {
                return Err(Error::new(Kind::OverflowError, "byte string is too large"));
            }
            // Reserve before advancing read-ahead or flushing pending writes.
            result
                .try_reserve_exact(size)
                .map_err(|_| Error::memory_error())?;
            self.take(size as u64)
                .read_to_end(&mut result)
                .map_err(errno_error)?;
            if result.len() < size {
                crate::compact_bytes(&mut result);
            }
        } else {
            self.read_to_end(&mut result).map_err(errno_error)?;
        }
        Ok(result)
    }

    pub(super) fn read_into(&mut self, dest: &mut [u8]) -> Result<usize> {
        let mut offset = 0;
        while offset < dest.len() {
            let n = self.read(&mut dest[offset..]).map_err(errno_error)?;
            if n == 0 {
                break;
            }
            offset += n;
        }
        Ok(offset)
    }

    pub(super) fn readline(&mut self) -> Result<Vec<u8>> {
        let mut result = Vec::new();
        self.read_until(b'\n', &mut result).map_err(errno_error)?;
        Ok(result)
    }
}

impl Random<Device> {
    pub(super) fn read_once(&mut self, limit: Option<usize>) -> Result<Vec<u8>> {
        let n = limit.unwrap_or(self.buffer.len());
        if self.pos < self.read_end || n == 0 {
            return self.read_bytes(Some(n.min(self.read_end.saturating_sub(self.pos))));
        }
        self.flush().map_err(errno_error)?;
        super::read_one_chunk(&mut self.file, n)
    }

    pub(super) fn close(mut self) -> io::Result<()> {
        let flushed = self.flush();
        self.file.close().and(flushed)
    }
}

impl<F: Read + Write + Seek> BufRead for Random<F> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.read_end {
            self.flush()?;
            self.read_end = self.file.read(&mut self.buffer)?;
            self.raw_pos = self.read_end;
        }
        Ok(&self.buffer[self.pos..self.read_end])
    }

    fn consume(&mut self, count: usize) {
        self.pos = (self.pos + count).min(self.read_end);
    }
}

impl<F: Read + Write + Seek> Read for Random<F> {
    fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
        if dest.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.read_end && dest.len() >= self.buffer.len() {
            self.flush()?;
            let direct = dest.len() / self.buffer.len() * self.buffer.len();
            return self.file.read(&mut dest[..direct]);
        }
        let available = self.fill_buf()?;
        let count = dest.len().min(available.len());
        dest[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}
