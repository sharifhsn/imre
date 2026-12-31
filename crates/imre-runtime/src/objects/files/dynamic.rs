//! CPython open() with a runtime mode, path protocol, or file descriptor.
//! Validate options before touching the resource. Codec lookup happens after
//! opening, so a failing text wrapper still observes creation and truncation.

use super::super::exceptions::{Filename, string_repr};
use super::device::Device;
use super::*;
use crate::ObjectOwner;
use num_traits::ToPrimitive;

struct Mode {
    access: u32,
    binary: bool,
    update: bool,
}

impl Mode {
    fn parse(
        mode: &str,
        encoding: Option<&str>,
        errors: Option<&str>,
        newline: Option<&str>,
    ) -> Result<Self> {
        if [Some(mode), encoding, errors, newline]
            .into_iter()
            .flatten()
            .any(|v| v.contains('\0'))
        {
            return Err(Error::new(Kind::ValueError, "embedded null character"));
        }
        let mut seen = [false; 128];
        for letter in mode.bytes() {
            if !matches!(letter, b'r' | b'w' | b'a' | b'x' | b'b' | b't' | b'+')
                || std::mem::replace(&mut seen[letter as usize], true)
            {
                return Err(Error::new(
                    Kind::ValueError,
                    format!("invalid mode: {}", string_repr(mode).as_str()),
                ));
            }
        }
        let has = |letter: u8| seen[letter as usize];
        let binary = has(b'b');
        if binary && has(b't') {
            return Err(Error::new(
                Kind::ValueError,
                "can't have text and binary mode at once",
            ));
        }
        let mut access = b"rwax"
            .iter()
            .enumerate()
            .filter(|&(_, &letter)| has(letter));
        let first = access.next();
        if access.next().is_some() {
            return Err(Error::new(
                Kind::ValueError,
                "must have exactly one of create/read/write/append mode",
            ));
        }
        if binary {
            for (arg, message) in [
                (encoding, "binary mode doesn't take an encoding argument"),
                (errors, "binary mode doesn't take an errors argument"),
                (newline, "binary mode doesn't take a newline argument"),
            ] {
                if arg.is_some() {
                    return Err(Error::new(Kind::ValueError, message));
                }
            }
        }
        let Some((index, _)) = first else {
            return Err(Error::new(
                Kind::ValueError,
                "Must have exactly one of create/read/write/append mode and at most one plus",
            ));
        };
        Ok(Self {
            access: index as u32,
            binary,
            update: has(b'+'),
        })
    }
}

enum Target {
    Text(StrOwner),
    Bytes(crate::BytesOwner),
    Descriptor(i32),
}

impl Target {
    /// # Safety
    /// The caller roots a str, bytes, Path or integer, either directly
    /// with its concrete tag, or inside a closed union (tag 8).
    unsafe fn decode(word: usize, tag: u32) -> Result<Self> {
        let (word, tag) = if tag == 8 {
            (crate::objects::unions::member(word).0, (word & 7) as u32)
        } else {
            (word, tag)
        };
        // SAFETY: path spellings and bytes remain owned after this expression.
        // Both closed and direct descriptor arguments now carry native Int words.
        unsafe {
            Ok(match tag {
                0 => Self::Text(StrOwner::acquire_word(word)),
                1 => Self::Bytes(crate::acquire_bytes(word)),
                6 => Self::Text(
                    object(word as *const Object)
                        .0
                        .with(|s| s.path_text().clone()),
                ),
                7 => {
                    let fd = Int::borrow(word).big().to_i32().ok_or_else(|| {
                        Error::new(
                            Kind::TypeError,
                            "expected str, bytes or os.PathLike object, not int",
                        )
                    })?;
                    if fd < 0 {
                        return Err(Error::new(Kind::ValueError, "negative file descriptor"));
                    }
                    Self::Descriptor(fd)
                }
                _ => unreachable!(),
            })
        }
    }

    fn open(self, mode: &Mode, closefd: bool) -> Result<(Device, usize, Filename)> {
        match self {
            Self::Descriptor(fd) => {
                // A failed FileIO initialization must leave a caller's fd live.
                let status = super::super::os::descriptor_status(fd).map_err(errno_error)?;
                if status.st_mode & libc::S_IFMT == libc::S_IFDIR {
                    return Err(errno_with_filenames(
                        io::Error::from_raw_os_error(libc::EISDIR),
                        Some(Filename::Descriptor(fd)),
                        None,
                    ));
                }
                if mode.access == 2 {
                    // SAFETY: lseek accepts a descriptor number and retains nothing.
                    if unsafe { libc::lseek(fd, 0, libc::SEEK_END) } < 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() != Some(libc::ESPIPE) {
                            return Err(errno_error(error));
                        }
                    }
                }
                let capacity = crate::text_output::binary_capacity(status.st_blksize.into());
                Ok((
                    Device::descriptor(fd, closefd),
                    capacity,
                    Filename::Descriptor(fd),
                ))
            }
            path => {
                if !closefd {
                    return Err(Error::new(
                        Kind::ValueError,
                        "Cannot use closefd=False with file name",
                    ));
                }
                let (bytes, original): (&[u8], _) = match &path {
                    Self::Text(s) => (s.as_bytes(), Filename::Str(s.clone())),
                    Self::Bytes(b) => (b, Filename::Bytes(b.clone())),
                    Self::Descriptor(_) => unreachable!(),
                };
                let (file, metadata) = open_file_with(bytes, mode.access, mode.update, |error| {
                    errno_with_filenames(error, Some(original.clone()), None)
                })?;
                let capacity = crate::text_output::binary_capacity(metadata.blksize().into());
                Ok((file.into(), capacity, original))
            }
        }
    }
}

fn buffered(target: Target, mode: &Mode, closefd: bool) -> Result<ObjectOwner> {
    let (mut device, capacity, name) = target.open(mode, closefd)?;
    let fd = device.as_raw_fd();
    let (kind, stream) = if mode.update {
        if device.stream_position().is_err() {
            return Err(Error::new(
                Kind::UnsupportedOperation,
                "File or stream is not seekable.",
            ));
        }
        (
            FileKind::BinaryRandom,
            Stream::Random(random::Random::new(device, capacity)?),
        )
    } else if mode.access == 0 {
        (
            FileKind::BinaryRead,
            Stream::Read(Input::device(device, capacity)),
        )
    } else {
        (
            FileKind::BinaryWrite,
            Stream::Write(Output::device(device, capacity, true, false)?),
        )
    };
    Ok(FileState {
        fd: Some(fd),
        raw: false,
        weak_keys: None,
        stream: Some(stream),
        name: Some(name),
        mode: None,
        encoding: None,
        errors: None,
        kind,
    }
    .into_object())
}

/// # Safety
/// The generated caller roots the exact target accepted by Target::decode,
/// a non-null mode, and three independently nullable strings. A successful
/// result owns a TextIO (tag 3) or BinaryIO (tag 6) union member.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_dynamic_open(
    source: usize,
    tag: u32,
    mode: *const Str,
    encoding: usize,
    errors: usize,
    newline: usize,
    closefd: bool,
) -> usize {
    // SAFETY: generated string owners stay rooted for the whole call.
    let (spelling, encoding, errors, newline) = unsafe {
        (
            StrOwner::acquire_word(mode as usize),
            (encoding as *const Str).as_ref().map(Str::as_str),
            (errors as *const Str).as_ref().map(Str::as_str),
            (newline as *const Str).as_ref().map(Str::as_str),
        )
    };
    let result = (|| {
        let mode = Mode::parse(&spelling, encoding, errors, newline)?;
        // SAFETY: source and tag obey the generated ABI above.
        let target = unsafe { Target::decode(source, tag) }?;
        let file = buffered(target, &mode, closefd)?;
        if mode.binary {
            return Ok(ObjectOwner::into_raw(file) as usize | 6);
        }
        // SAFETY: the new binary buffer roots an open descriptor.
        let line_buffering = unsafe {
            file.0
                .with(|s| s.file().fd.is_some_and(super::super::os::isatty))
        };
        let text = wrapper::wrap(
            Some(file),
            encoding,
            errors,
            newline,
            line_buffering,
            false,
            false,
        )?;
        // SAFETY: this new text wrapper is private until the return. Its
        // mode reference outlives the caller's argument, including on close.
        unsafe {
            text.0.with_mut(|s| {
                s.file_mut().mode = Some(spelling);
            });
        }
        Ok(ObjectOwner::into_raw(text) as usize | 3)
    })();
    finish(result, 0)
}
