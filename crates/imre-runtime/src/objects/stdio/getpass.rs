//! POSIX getpass uses the controlling terminal first. All terminal state
//! changes are scoped to a single read, including errors and interruptions.

use super::{Error, Kind, Object, ObjectOwner, STDIN, files, original};
use crate::objects::{exceptions, stdlib, warnings};
use crate::{Result, Str};
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

struct Terminal {
    fd: RawFd,
    saved: libc::termios,
    active: bool,
}

impl Terminal {
    fn enter(fd: RawFd, masked: bool) -> io::Result<Self> {
        let mut state = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: on success tcgetattr initializes our termios storage.
        if unsafe { libc::tcgetattr(fd, state.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor query succeeded.
        let saved = unsafe { state.assume_init() };
        let mut mode = saved;
        mode.c_lflag &= !libc::ECHO;
        if masked {
            mode.c_lflag &= !libc::ICANON;
        }
        let mut guard = Self {
            fd,
            saved,
            active: true,
        };
        if let Err(err) = guard.set(&mode) {
            guard.restore()?;
            return Err(err);
        }
        Ok(guard)
    }

    fn set(&self, attrs: &libc::termios) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        let action = {
            // Darwin's <sys/termios.h> defines this flag to leave hardware
            // state unchanged. The Rust libc bindings omit it on macOS.
            const TCSASOFT: libc::c_int = 0x10;
            libc::TCSAFLUSH | TCSASOFT
        };
        #[cfg(not(target_os = "macos"))]
        let action = libc::TCSAFLUSH;
        loop {
            // SAFETY: the descriptor stays open and attrs is initialized.
            if unsafe { libc::tcsetattr(self.fd, action, attrs) } == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.active {
            self.set(&self.saved)?;
            self.active = false;
        }
        Ok(())
    }

    fn read(&self, buf: &mut [u8]) -> Result<usize> {
        loop {
            stdlib::check_interrupt()?;
            // SAFETY: buf is writable and the terminal is open throughout.
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(files::os_error(err));
            }
        }
    }

    fn line(&self) -> Result<Str> {
        let mut bytes = Vec::new();
        let mut buf = [0; 512];
        loop {
            let n = self.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let part = &buf[..n];
            let end = part.iter().position(|b| *b == b'\n');
            files::append_read_bytes(&mut bytes, &part[..end.map_or(n, |i| i + 1)])?;
            if end.is_some() {
                break;
            }
        }
        files::decode_utf8_text(bytes)
    }

    fn masked_line(&self, output: &mut Output<'_>, echo: &str) -> Result<Str> {
        let mut text = String::new();
        let mut eof_pressed = false;
        loop {
            let mut buf = [0; 4];
            if self.read(&mut buf[..1])? == 0 {
                return Err(Error::without_args(Kind::EOFError));
            }
            match buf[0] {
                b'\r' | b'\n' => break,
                3 => return Err(Error::without_args(Kind::KeyboardInterrupt)),
                8 | 127 => {
                    if text.pop().is_some() {
                        output.write("\x08 \x08")?;
                    }
                }
                4 if eof_pressed => break,
                4 => eof_pressed = true,
                0 => continue,
                first => {
                    let width = match first {
                        0xc2..=0xdf => 2,
                        0xe0..=0xef => 3,
                        0xf0..=0xf4 => 4,
                        _ => 1,
                    };
                    let mut n = 1;
                    while n < width {
                        let more = self.read(&mut buf[n..width])?;
                        if more == 0 {
                            break;
                        }
                        n += more;
                    }
                    let ch = files::decode_utf8_text(buf[..n].to_vec())?;
                    text.try_reserve(ch.len())
                        .map_err(|_| Error::allocation())?;
                    text.push_str(&ch);
                    output.write(echo)?;
                    eof_pressed = false;
                }
            }
        }
        Ok(Str::from(text))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

enum Output<'a> {
    Terminal(&'a mut std::fs::File),
    Stream(ObjectOwner),
}

impl Output<'_> {
    fn write(&mut self, text: &str) -> Result<()> {
        match self {
            Self::Terminal(file) => {
                use io::Write;
                file.write_all(text.as_bytes()).map_err(files::os_error)?;
                file.flush().map_err(files::os_error)
            }
            Self::Stream(stream) => {
                // SAFETY: both standard streams and checked text streams
                // use FileState, and no user code runs inside the borrow.
                unsafe {
                    stream.0.with_mut(|s| {
                        s.file_mut().write(text)?;
                        s.file_mut().flush()
                    })
                }
            }
        }
    }
}

fn strip_line(mut line: Str) -> Result<Str> {
    if line.is_empty() {
        return Err(Error::without_args(Kind::EOFError));
    }
    if line.ends_with('\n') {
        line.pop();
    }
    Ok(line)
}

fn getpass(prompt: &str, stream: Option<ObjectOwner>, echo: Option<&str>) -> Result<Str> {
    if let Some(c) = echo
        && !(c.len() == 1 && (b' '..=b'~').contains(&c.as_bytes()[0]))
    {
        return Err(Error::new(
            Kind::ValueError,
            format!(
                "'echo_char' must be a single printable ASCII character, got: {}",
                exceptions::string_repr(c),
            ),
        ));
    }

    let mut tty = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open("/dev/tty")
        .ok();
    let closed = tty.is_none()
        && STDIN.with(|slot| {
            slot.get().is_some_and(|file| {
                // SAFETY: the thread-local owner is live through the check.
                unsafe { file.0.with_mut(|s| s.file_mut().closed()) }
            })
        });
    let fd = tty.as_ref().map_or(libc::STDIN_FILENO, AsRawFd::as_raw_fd);
    let mut output = match (stream, tty.as_mut()) {
        (Some(file), _) => Output::Stream(file),
        (_, Some(file)) => Output::Terminal(file),
        _ => Output::Stream(original(true)),
    };
    let value = if !closed && let Ok(mut terminal) = Terminal::enter(fd, echo.is_some()) {
        let read = (|| {
            if !prompt.is_empty() {
                output.write(prompt)?;
            }
            match echo {
                Some(c) => terminal.masked_line(&mut output, c),
                None => strip_line(terminal.line()?),
            }
        })();
        terminal.restore().map_err(files::os_error)?;
        read?
    } else {
        // The fallback emits both a filterable Python warning and an
        // unconditional message to the selected stream before reading.
        warnings::internal_warning(
            Kind::GetPassWarning,
            "getpass",
            "getpass.py",
            if closed { 66 } else { 99 },
            "Can not control echo on the terminal.",
        )?;
        output.write("Warning: Password input may be echoed.\n")?;
        if !prompt.is_empty() {
            output.write(prompt)?;
        }
        if closed {
            return Err(Error::new(
                Kind::ValueError,
                "I/O operation on closed file.",
            ));
        }
        strip_line(crate::sys::read_input_line()?)?
    };
    output.write("\n")?;
    Ok(value)
}

/// # Safety
/// The caller roots the prompt, any supplied native text stream and optional
/// echo character. Null pointers represent Python None for the latter two.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_getpass(
    prompt: *const Str,
    stream: *const Object,
    echo: *const Str,
) -> *const Str {
    // SAFETY: the checked arguments remain alive across input and cleanup.
    let (prompt, stream, echo) = unsafe {
        (
            &*prompt,
            (!stream.is_null()).then(|| ObjectOwner::acquire_word(stream as usize)),
            echo.as_ref().map(Str::as_str),
        )
    };
    crate::finish_input(getpass(prompt, stream, echo))
}
