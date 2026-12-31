//! An open path transfers an owned File. An integer descriptor passed by
//! Python can be shared, replaced or closed independently with os operations.
//! Keep its number and use POSIX calls directly, never claim Rust ownership
//! over a descriptor that might already belong to a different stream.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, RawFd};

pub(crate) enum Device {
    File(File),
    Descriptor(Descriptor),
}

pub(crate) struct Descriptor {
    fd: RawFd,
    closefd: bool,
}

impl Descriptor {
    fn close(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.closefd) {
            // SAFETY: close accepts descriptor numbers, including stale ones.
            // Never retry an interrupted close on a possibly reused number.
            if unsafe { libc::close(self.fd) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl From<File> for Device {
    fn from(file: File) -> Self {
        Self::File(file)
    }
}

impl AsRawFd for Device {
    fn as_raw_fd(&self) -> RawFd {
        match self {
            Self::File(file) => file.as_raw_fd(),
            Self::Descriptor(file) => file.fd,
        }
    }
}

fn transfer(mut operation: impl FnMut() -> isize) -> io::Result<usize> {
    loop {
        let result = operation();
        if result >= 0 {
            return Ok(result as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

impl Device {
    pub(super) fn descriptor(fd: RawFd, closefd: bool) -> Self {
        Self::Descriptor(Descriptor { fd, closefd })
    }

    pub(super) fn close(self) -> io::Result<()> {
        match self {
            Self::File(file) => super::close_file(file),
            Self::Descriptor(mut file) => file.close(),
        }
    }

    pub(super) fn read_uninit(&mut self, buf: &mut [MaybeUninit<u8>]) -> io::Result<usize> {
        match self {
            Self::File(file) => rustix::io::retry_on_intr(|| {
                rustix::io::read(&*file, &mut *buf).map(|(initialized, _)| initialized.len())
            })
            .map_err(Into::into),
            Self::Descriptor(file) => transfer(|| {
                // SAFETY: read initializes at most the writable slice length.
                unsafe { libc::read(file.fd, buf.as_mut_ptr().cast(), buf.len()) }
            }),
        }
    }
}

impl Read for Device {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buf),
            Self::Descriptor(file) => transfer(|| {
                // SAFETY: the caller supplies an exclusive byte slice for this call.
                unsafe { libc::read(file.fd, buf.as_mut_ptr().cast(), buf.len()) }
            }),
        }
    }
}

impl Write for Device {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.write(buf),
            Self::Descriptor(file) => transfer(|| {
                // SAFETY: the input slice stays live through each write attempt.
                unsafe { libc::write(file.fd, buf.as_ptr().cast(), buf.len()) }
            }),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Both underlying handles are unbuffered. Their Python owners keep
        // the pending bytes, and flushing does not imply an fsync.
        Ok(())
    }
}

impl Seek for Device {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(pos),
            Self::Descriptor(file) => {
                let (offset, origin) = match pos {
                    SeekFrom::Start(n) => (
                        i64::try_from(n).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?,
                        libc::SEEK_SET,
                    ),
                    SeekFrom::End(n) => (n, libc::SEEK_END),
                    SeekFrom::Current(n) => (n, libc::SEEK_CUR),
                };
                // SAFETY: lseek takes only integer arguments.
                let result = unsafe { libc::lseek(file.fd, offset, origin) };
                if result < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(result as u64)
                }
            }
        }
    }
}
