//! POSIX descriptors are integers in the program's descriptor table. A call
//! can observe a closed number or a number subsequently reused by the kernel.
use crate::Word;

#[cfg(target_os = "linux")]
mod copy_range;
mod credentials;
pub(crate) use credentials::{
    credential_id, getegid, geteuid, getgid, getgroups, getuid, max_groups, setgroups, setregid,
    setreuid,
};
#[cfg(target_os = "linux")]
pub(crate) use credentials::{getresgid, getresuid, setresgid, setresuid};

use super::exceptions::{Error, Filename, Kind, Result, finish};
use super::files::{errno_error, errno_with_filenames};
use super::{Int, Str, c_int};
use crate::StrOwner;
use num_traits::ToPrimitive;
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};

pub(super) mod links;
pub(crate) mod scandir;
pub(super) mod stat_result;
pub(crate) use links::{link_at, readlink_at, symlink_at};
pub(crate) use stat_result::float_seconds;

/// Sample the POSIX process and waited-for child CPU clocks, in seconds.
#[cfg(unix)]
pub(crate) fn times() -> Result<[f64; 5]> {
    // SAFETY: _SC_CLK_TCK is a parameterless sysconf query.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks < 1 {
        return Err(Error::new(
            Kind::RuntimeError,
            "cannot read ticks_per_second",
        ));
    }
    let mut process = std::mem::MaybeUninit::<libc::tms>::uninit();
    // SAFETY: times writes a tms on success. Clear this thread's errno before
    // sampling because an elapsed clock_t can wrap to the error sentinel.
    let elapsed = unsafe {
        #[cfg(target_os = "linux")]
        {
            *libc::__errno_location() = 0;
        }
        #[cfg(target_vendor = "apple")]
        {
            *libc::__error() = 0;
        }
        #[cfg(target_os = "android")]
        {
            *libc::__errno() = 0;
        }
        libc::times(process.as_mut_ptr())
    };
    if elapsed == !0 {
        return Err(errno_error(io::Error::last_os_error()));
    }
    // SAFETY: times initialized the four counters.
    let process = unsafe { process.assume_init() };
    Ok([
        process.tms_utime,
        process.tms_stime,
        process.tms_cutime,
        process.tms_cstime,
        elapsed,
    ]
    .map(|count| count as f64 / ticks as f64))
}

/// The process id. WASI has none and std panics there; report 42, the value
/// wasi-libc's emulated getpid (and so CPython on WASI) returns.
pub(crate) fn process_id() -> u32 {
    #[cfg(target_os = "wasi")]
    return 42;
    #[cfg(not(target_os = "wasi"))]
    std::process::id()
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_getpid() -> Word {
    Int::from_usize(process_id() as usize).into_raw()
}

/// The target's primary or alternate separator, shared by typed and boxed imports.
pub(crate) fn os_separator(alternate: bool) -> Option<&'static str> {
    match (cfg!(windows), alternate) {
        (false, true) => None,
        (true, false) => Some(r"\"),
        _ => Some("/"),
    }
}

/// Return the target OS separator as an interned one-character string, or None.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_separator(alternate: u32) -> *const Str {
    let Some(sep) = os_separator(alternate != 0) else {
        return std::ptr::null();
    };
    separator_string(sep)
}

pub(crate) const LINE_SEPARATOR: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// Return the target operating system's text line separator.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_linesep() -> *const Str {
    separator_string(LINE_SEPARATOR)
}

/// Return the target search-path separator as an interned one-character string.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_pathsep() -> *const Str {
    separator_string(if cfg!(windows) { ";" } else { ":" })
}

fn separator_string(sep: &str) -> *const Str {
    finish(
        super::text::try_owned_string(sep).map(StrOwner::into_raw),
        std::ptr::null(),
    )
}

/// Query the same POSIX metadata for Path views, fresh predicates, and metadata copies.
pub(super) fn metadata(
    path: impl AsRef<std::path::Path>,
    follow: bool,
) -> io::Result<std::fs::Metadata> {
    if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    }
}

/// Snapshot names and the kernel's directory-entry types without looking up an inode.
pub(super) fn directory_entry_types(
    root: &str,
) -> io::Result<Vec<(std::ffi::OsString, rustix::fs::FileType)>> {
    use crate::os_unix::ffi::OsStringExt;
    use rustix::fs::{Dir, Mode, OFlags, open};

    let fd = open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut entries = Vec::new();
    for item in Dir::new(fd)? {
        let entry = item?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b"..") {
            entries.push((
                std::ffi::OsString::from_vec(name.to_vec()),
                entry.file_type(),
            ));
        }
    }
    Ok(entries)
}

macro_rules! descriptor_constants {
    ($($name:ident = $flag:ident),* $(,)?) => {
        $(#[unsafe(no_mangle)]
        pub static $name: Word = ((libc::$flag as Word) << 1) | 1;)*
    };
    ($names:ident: $ty:ty; $($name:ident = $flag:ident),* $(,)?) => {
        descriptor_constants! { $($name = $flag),* }
        pub(crate) const $names: &[(&str, $ty)] = &[$((stringify!($flag), libc::$flag)),*];
    };
    ($lookup:ident -> $ty:ty; $($name:ident = $flag:ident),* $(,)?) => {
        descriptor_constants! { $($name = $flag),* }
        pub(crate) fn $lookup(name: &str) -> Option<$ty> {
            match name {
                $(stringify!($flag) => Some(libc::$flag),)*
                _ => None,
            }
        }
    };
}
descriptor_constants! { DESCRIPTOR_CONSTANTS: i32;
    imre_os_f_ok = F_OK, imre_os_r_ok = R_OK, imre_os_w_ok = W_OK, imre_os_x_ok = X_OK,
    imre_os_wnohang = WNOHANG,
    imre_os_o_rdonly = O_RDONLY, imre_os_o_wronly = O_WRONLY, imre_os_o_rdwr = O_RDWR,
    imre_os_o_append = O_APPEND, imre_os_o_creat = O_CREAT, imre_os_o_excl = O_EXCL,
    imre_os_o_trunc = O_TRUNC, imre_os_o_cloexec = O_CLOEXEC, imre_os_o_directory = O_DIRECTORY,
    imre_os_o_nofollow = O_NOFOLLOW, imre_os_o_nonblock = O_NONBLOCK,
    imre_os_seek_data = SEEK_DATA, imre_os_seek_hole = SEEK_HOLE,
}
// os defines the standard seek origins itself; POSIX only publishes the other flags.
descriptor_constants! { SEEK_ORIGINS: i32;
    imre_os_seek_set = SEEK_SET, imre_os_seek_cur = SEEK_CUR, imre_os_seek_end = SEEK_END,
}
// The Linux posix initializer installs these flags in the live module dictionary.
#[cfg(target_os = "linux")]
descriptor_constants! { imre_os_o_path = O_PATH, imre_os_o_tmpfile = O_TMPFILE, imre_os_o_noctty = O_NOCTTY }

descriptor_constants! { poll_constant -> i16;
    imre_os_pollin = POLLIN, imre_os_pollpri = POLLPRI, imre_os_pollout = POLLOUT,
    imre_os_pollerr = POLLERR, imre_os_pollhup = POLLHUP, imre_os_pollnval = POLLNVAL,
}

/// Return a kernel path and the filesystem-protocol value to keep on OSError.
///
/// # Safety
/// `value` is the rooted str, bytes or Path selected by `tag`.
unsafe fn syscall_path(
    value: *const (),
    tag: u32,
    function: &str,
    parameter: &str,
) -> Result<(CString, Filename)> {
    let terminated = |bytes: &[u8]| {
        CString::new(bytes).map_err(|_| {
            Error::new(
                Kind::ValueError,
                format!("{function}: embedded null character in {parameter}"),
            )
        })
    };
    if tag == 1 {
        // SAFETY: the caller roots this bytes handle through conversion.
        let bytes: crate::BytesOwner = unsafe { crate::acquire_bytes(value as Word) };
        return Ok((terminated(&bytes)?, Filename::Bytes(bytes)));
    }
    // SAFETY: exact str is borrowed; Path.__fspath__ supplies an owned str.
    let text = unsafe {
        match tag {
            0 => crate::StrOwner::acquire_word(value as Word),
            2 => StrOwner::from_raw(super::paths::imre_path_text(value.cast())),
            _ => unreachable!(),
        }
    };
    Ok((terminated(text.as_bytes())?, Filename::Str(text)))
}

/// Open relative to an optional directory fd. Set close-on-exec atomically.
///
/// # Safety
/// The caller roots an exact Bytes (tag 1) or Str (tag 0) for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_open(
    path: *const (),
    bytes: u32,
    flags: Word,
    mode: Word,
    dir_fd: Word,
) -> Word {
    finish(
        (|| {
            // SAFETY: the caller's representation tag describes this rooted path.
            let (name, path) = unsafe { syscall_path(path, bytes, "open", "path") }?;
            let flags = c_int(flags)?;
            let mode = c_int(mode)?;
            // SAFETY: dir_fd is a rooted optional integer according to the ABI.
            let dir_fd = unsafe { directory_fd(dir_fd) }?;
            open_at(&name, flags, mode, dir_fd, super::stdlib::check_interrupt)?
                .map(|fd| Int::from_usize(fd.into_raw_fd() as usize).into_raw())
                .map_err(|error| errno_with_filenames(error, Some(path), None))
        })(),
        0,
    )
}

/// Open relative to a directory descriptor in a single syscall with atomic close-on-exec.
pub(crate) fn open_at_once(path: &CStr, flags: i32, mode: i32, dir_fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: path is terminated and the variadic mode is promoted to int.
    let fd = unsafe { libc::openat(dir_fd, path.as_ptr(), flags | libc::O_CLOEXEC, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returns a new owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Let an interrupted caller run its signal handlers before retrying.
/// Handler exceptions bypass the caller's filename decoration for syscall errors.
pub(crate) fn open_at<E>(
    path: &CStr,
    flags: i32,
    mode: i32,
    dir_fd: i32,
    mut dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<io::Result<OwnedFd>, E> {
    loop {
        match open_at_once(path, flags, mode, dir_fd) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => dispatch()?,
            result => return Ok(result),
        }
    }
}

/// Remove the named entry relative to dir_fd without following a final symlink.
pub(crate) fn unlink_at(path: &CStr, dir_fd: i32, directory: bool) -> io::Result<()> {
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: path remains NUL-terminated for the duration of the syscall.
    if unsafe { libc::unlinkat(dir_fd, path.as_ptr(), flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Remove the entry itself, using the raw spelling even for trailing slashes.
/// Validate the path before converting the optional directory descriptor.
///
/// # Safety
/// The caller roots the path for its static tag and the optional integer word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_unlink(value: *const (), tag: u32, fd: Word, remove: u32) {
    let result = (|| {
        let function = if remove == 0 { "unlink" } else { "remove" };
        // SAFETY: the path's owner stays live through the syscall and error rendering.
        let (path, name) = unsafe { syscall_path(value, tag, function, "path") }?;
        // SAFETY: fd is a rooted optional integer.
        let dir_fd = unsafe { directory_fd(fd) }?;
        unlink_at(&path, dir_fd, false)
            .map_err(|error| errno_with_filenames(error, Some(name), None))
    })();
    finish(result, ());
}

/// Convert a rooted optional directory descriptor after validating the path.
unsafe fn directory_fd(fd: Word) -> Result<libc::c_int> {
    Ok(if fd == 0 {
        libc::AT_FDCWD
    } else {
        // SAFETY: a nonzero optional integer has the native tagged-int ABI.
        let integer = unsafe { Int::borrow(fd) };
        directory_fd_number(&integer)?
    })
}

/// Convert an optional directory argument using its descriptor-specific overflow bounds.
pub(crate) fn directory_fd_number(integer: &Int) -> Result<i32> {
    let n = integer.big();
    n.to_i32().ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            if n.sign() == num_bigint::Sign::Minus {
                "fd is less than minimum"
            } else {
                "fd is greater than maximum"
            },
        )
    })
}

fn checked(ret: libc::c_int) -> Result<libc::c_int> {
    if ret < 0 {
        Err(errno_error(io::Error::last_os_error()))
    } else {
        Ok(ret)
    }
}

/// Like strerror(3), describe known and unknown target errno values.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_strerror(code: Word) -> *const Str {
    finish(
        c_int(code).and_then(|code| {
            crate::sys::with_errno_message(code, |message| {
                let text = message.to_string_lossy();
                Ok(StrOwner::into_raw(StrOwner::new(Str::from(text.as_ref()))))
            })
        }),
        std::ptr::null(),
    )
}

/// Move the shared open-file offset, retaining the kernel's errors for pipes,
/// closed descriptors, and unsupported sparse-file seeks.
///
/// # Safety
/// All arguments are rooted tagged Python integers for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_lseek(fd: Word, position: Word, whence: Word) -> Word {
    finish(
        (|| {
            let fd = c_int(fd)?;
            // SAFETY: the compiler retains the exact integer for the call.
            let position = unsafe { Int::borrow(position) };
            let position = position
                .as_small()
                .or_else(|| position.big().to_i64())
                .ok_or_else(|| {
                    Error::new(
                        Kind::OverflowError,
                        "Python int too large to convert to C long",
                    )
                })?;
            let whence = c_int(whence)?;
            seek(fd, position, whence).map(|offset| {
                Int::small(offset)
                    .unwrap_or_else(|| Int::new(offset.into()))
                    .into_raw()
            })
        })(),
        0,
    )
}

/// Set an open file's length without changing its offset or taking ownership.
pub(crate) fn truncate(fd: i32, length: i64) -> io::Result<()> {
    // SAFETY: ftruncate takes two integers and retains no pointers or descriptor ownership.
    if unsafe { libc::ftruncate(fd, length) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Seek on the open file description shared by the descriptor and its duplicates.
pub(crate) fn seek(fd: i32, position: i64, whence: i32) -> Result<i64> {
    // SAFETY: lseek takes integer values and retains no pointers.
    let offset = unsafe { libc::lseek(fd, position, whence) };
    if offset < 0 {
        Err(errno_error(io::Error::last_os_error()))
    } else {
        Ok(offset)
    }
}

/// Close exactly once: retrying an interrupted close can close a reused fd.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_close(fd: Word) {
    finish(c_int(fd).and_then(close), ());
}

/// Open a caller-owned process descriptor with the kernel's close-on-exec guarantee.
#[cfg(target_os = "linux")]
pub(crate) fn pidfd_open(pid: libc::pid_t, flags: u32) -> Result<libc::c_int> {
    // SAFETY: pidfd_open takes only integer arguments and returns an fd or -1.
    checked(unsafe { libc::syscall(libc::SYS_pidfd_open, pid, flags) } as libc::c_int)
}

/// Return the process group selected by the kernel for this PID.
#[cfg(unix)]
pub(crate) fn getpgid(pid: libc::pid_t) -> Result<libc::pid_t> {
    // SAFETY: getpgid takes a process ID and retains no pointers.
    checked(unsafe { libc::getpgid(pid) })
}

/// Set a process group, preserving the kernel's membership and permission checks.
#[cfg(unix)]
pub(crate) fn setpgid(pid: libc::pid_t, group: libc::pid_t) -> Result<()> {
    // SAFETY: setpgid accepts two integers and reports failures through errno.
    checked(unsafe { libc::setpgid(pid, group) }).map(|_| ())
}

/// Read the kernel session ID without changing the caller's process state.
pub(crate) fn getsid(pid: libc::pid_t) -> Result<libc::pid_t> {
    // SAFETY: getsid accepts any pid_t and retains no pointers.
    checked(unsafe { libc::getsid(pid) })
}

/// Send a signal to a POSIX process or process group, including signal zero's existence check.
pub(crate) fn kill(pid: libc::pid_t, signal: libc::c_int) -> Result<()> {
    // SAFETY: kill takes only integers and reports failure through errno.
    checked(unsafe { libc::kill(pid, signal) }).map(|_| ())
}

/// Wait once, leaving a zero PID when WNOHANG finds no reportable state.
pub(crate) fn waitid(
    idtype: libc::idtype_t,
    id: libc::id_t,
    options: libc::c_int,
) -> io::Result<libc::siginfo_t> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    // SAFETY: waitid receives writable siginfo storage and retains no pointer.
    if unsafe { libc::waitid(idtype, id, info.as_mut_ptr(), options) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: all bytes were initialized before the kernel wrote the child status.
    Ok(unsafe { info.assume_init() })
}

/// Wait for a child independently of Popen and return its unmodified POSIX status.
pub(crate) fn waitpid<E: From<Error>>(
    pid: libc::pid_t,
    options: libc::c_int,
    mut dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<[i32; 2], E> {
    let mut status = 0;
    loop {
        // SAFETY: waitpid writes to the given status slot and retains no pointer.
        let child = unsafe { libc::waitpid(pid, &mut status, options) };
        if child >= 0 {
            return Ok([child, status]);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(errno_error(error).into());
        }
        dispatch()?;
    }
}

/// Apply a POSIX lock relative to the borrowed descriptor's current position.
#[cfg(target_os = "linux")]
pub(crate) fn lockf(fd: i32, command: i32, length: libc::off_t) -> io::Result<()> {
    // SAFETY: lockf takes only integers and retains no pointers or descriptor ownership.
    if unsafe { libc::lockf(fd, command, length) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Close the descriptor once, including when the kernel reports an interrupt.
pub(crate) fn close(fd: i32) -> Result<()> {
    // SAFETY: close accepts any descriptor number, including an invalid one.
    checked(unsafe { libc::close(fd) }).map(|_| ())
}

/// Close the descriptors in `[low, high)`, ignoring individual close errors.
pub(crate) fn close_range(low: i32, high: i32) {
    let low = low.max(0);
    if low >= high {
        return;
    }
    #[cfg(target_os = "linux")]
    // SAFETY: the syscall accepts descriptor numbers with an inclusive upper bound.
    if unsafe { libc::syscall(libc::SYS_close_range, low as u32, (high - 1) as u32, 0) } == 0 {
        return;
    }
    for fd in low..high {
        // SAFETY: close accepts any descriptor number. Retrying could close a reused fd.
        unsafe { libc::close(fd) };
    }
}

/// Duplicate the open file description with close-on-exec already set.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_dup(fd: Word) -> Word {
    finish(
        c_int(fd)
            .and_then(dup)
            .map(|fd| Int::from_usize(fd as usize).into_raw()),
        0,
    )
}

/// Validate the range of a Python integer descriptor before converting the next argument.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_transfer_fd(fd: Word) -> Word {
    finish(c_int(fd).map(|_| fd), 0)
}

/// Read at most length bytes from a borrowed descriptor.
///
/// # Safety
/// The compiler retains both integer arguments, and fd was normalized to C int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_read(fd: Word, length: Word) -> *const crate::Bytes {
    // SAFETY: the tagged length is rooted by the caller.
    let length = unsafe { Int::borrow(length) };
    finish(
        (|| {
            let length = crate::signed_index(&length).ok_or_else(|| {
                Error::new(
                    Kind::OverflowError,
                    "Python int too large to convert to C ssize_t",
                )
            })?;
            read(c_int(fd)?, length, None, super::stdlib::check_interrupt)
                .map(|bytes| crate::BytesOwner::into_raw(crate::BytesOwner::new(bytes)))
        })(),
        std::ptr::null(),
    )
}

/// Write the contiguous bytes supplied by a typed caller, returning the actual count.
///
/// # Safety
/// The immutable bytes handle is rooted, and fd was normalized to C int.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_write(fd: Word, bytes: *const crate::Bytes) -> Word {
    // SAFETY: the compiler roots bytes throughout this synchronous call.
    let bytes = unsafe { &*bytes };
    finish(
        c_int(fd)
            .and_then(|fd| {
                transfer(
                    // SAFETY: the rooted bytes remain live across the write.
                    || unsafe { try_write(fd, bytes.as_ptr(), bytes.len(), None) },
                    super::stdlib::check_interrupt,
                )
            })
            .map(|n| Int::from_usize(n).into_raw()),
        0,
    )
}

/// A nonnegative count is a complete result, even after a short write or at EOF.
fn transferred(count: isize) -> Result<Option<usize>> {
    if count >= 0 {
        return Ok(Some(count as usize));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(None)
    } else {
        Err(errno_error(error))
    }
}

fn transfer<E: From<Error>>(
    mut syscall: impl FnMut() -> Result<Option<usize>>,
    mut dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<usize, E> {
    loop {
        if let Some(count) = syscall()? {
            return Ok(count);
        }
        dispatch()?;
    }
}

#[cfg(target_os = "linux")]
pub(crate) enum RangeTransfer {
    CopyFileRange,
    Splice(u32),
}

#[cfg(target_os = "linux")]
impl RangeTransfer {
    /// Transfer between borrowed descriptors, dispatching signals before retrying an interrupted syscall.
    pub(crate) fn run<E: From<Error>>(
        self,
        src: i32,
        dst: i32,
        count: usize,
        mut offset_src: Option<i64>,
        mut offset_dst: Option<i64>,
        dispatch: impl FnMut() -> std::result::Result<(), E>,
    ) -> std::result::Result<usize, E> {
        let (syscall, flags) = match self {
            Self::CopyFileRange => (libc::SYS_copy_file_range, 0),
            Self::Splice(flags) => (libc::SYS_splice, flags),
        };
        let offset_src = offset_src
            .as_mut()
            .map_or(std::ptr::null_mut(), std::ptr::from_mut);
        let offset_dst = offset_dst
            .as_mut()
            .map_or(std::ptr::null_mut(), std::ptr::from_mut);
        transfer(
            || {
                // SAFETY: each non-null pointer refers to a distinct, live, writable Linux loff_t.
                let copied = unsafe {
                    libc::syscall(syscall, src, offset_src, dst, offset_dst, count, flags)
                };
                transferred(copied as isize)
            },
            dispatch,
        )
    }
}

/// Copy through the kernel, borrowing both descriptors and any explicit input offset.
#[cfg(target_os = "linux")]
pub(crate) fn sendfile<E: From<Error>, F: std::os::fd::AsRawFd>(
    mut out_fd: impl FnMut() -> Result<F>,
    in_fd: i32,
    mut offset: Option<libc::off_t>,
    count: isize,
    dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<usize, E> {
    crate::initialize_io();
    let offset = offset
        .as_mut()
        .map_or(std::ptr::null_mut(), std::ptr::from_mut);
    // SAFETY: a non-null offset points to our live, writable off_t throughout the call.
    // The kernel validates the raw descriptors and receives the count as size_t.
    transfer(
        || {
            let output = out_fd()?;
            // SAFETY: output stays live for the syscall; offset is null or points to our off_t.
            transferred(unsafe {
                libc::sendfile(output.as_raw_fd(), in_fd, offset, count as usize)
            })
        },
        dispatch,
    )
}

/// Issue getrandom even for an empty request, returning any successful short read.
#[cfg(target_os = "linux")]
pub(crate) fn getrandom<E: From<Error>>(
    size: isize,
    flags: i32,
    dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<Vec<u8>, E> {
    let length = usize::try_from(size)
        .map_err(|_| errno_error(io::Error::from_raw_os_error(libc::EINVAL)))?;
    if length > crate::MAX_BYTES_LEN {
        return Err(Error::memory_error().into());
    }
    let mut bytes = Vec::<u8>::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Error::memory_error())?;
    let count = transfer(
        || {
            // SAFETY: the kernel writes at most length bytes into the reserved buffer.
            let count =
                unsafe { libc::syscall(libc::SYS_getrandom, bytes.as_mut_ptr(), length, flags) };
            transferred(count as isize)
        },
        dispatch,
    )?;
    // SAFETY: a successful return reports exactly the number of bytes the kernel initialized.
    unsafe { bytes.set_len(count) };
    crate::compact_bytes(&mut bytes);
    Ok(bytes)
}

/// Read from the shared file position, or leave it untouched when given an offset.
pub(crate) fn read<E: From<Error>>(
    fd: i32,
    length: isize,
    offset: Option<libc::off_t>,
    dispatch: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<Vec<u8>, E> {
    let length = usize::try_from(length)
        .map_err(|_| errno_error(io::Error::from_raw_os_error(libc::EINVAL)))?;
    #[cfg(target_os = "macos")]
    let length = if offset.is_none() {
        length.min(i32::MAX as usize)
    } else {
        length
    };
    if length > crate::MAX_BYTES_LEN {
        return Err(Error::new(Kind::OverflowError, "byte string is too large").into());
    }
    let mut bytes = Vec::<u8>::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Error::memory_error())?;
    let count = transfer(
        || {
            let buffer = bytes.as_mut_ptr().cast();
            // SAFETY: both syscalls borrow fd and initialize at most length bytes
            // in the reserved buffer, without retaining the pointer.
            let count = unsafe {
                match offset {
                    Some(offset) => libc::pread(fd, buffer, length, offset),
                    None => libc::read(fd, buffer, length),
                }
            };
            transferred(count)
        },
        dispatch,
    )?;
    // SAFETY: the successful syscall initialized exactly count bytes, including zero at EOF.
    unsafe { bytes.set_len(count) };
    crate::compact_bytes(&mut bytes);
    Ok(bytes)
}

/// Read directly into an exported buffer. An interrupted call needs signal dispatch before retry.
pub(crate) fn try_readinto(fd: i32, dst: &mut [u8]) -> Result<Option<usize>> {
    let length = dst.len();
    #[cfg(target_os = "macos")]
    let length = length.min(i32::MAX as usize);
    // SAFETY: read writes at most length bytes into the borrowed slice and retains no pointer.
    transferred(unsafe { libc::read(fd, dst.as_mut_ptr().cast(), length) })
}

/// Read directly into a byte vector's uninitialized spare capacity.
pub(crate) fn try_read_spare(
    fd: i32,
    dst: &mut [std::mem::MaybeUninit<u8>],
) -> Result<Option<usize>> {
    let length = dst.len();
    #[cfg(target_os = "macos")]
    let length = length.min(i32::MAX as usize);
    // SAFETY: read initializes at most length bytes and does not retain the spare-capacity pointer.
    transferred(unsafe { libc::read(fd, dst.as_mut_ptr().cast(), length) })
}

/// Attempt one write, returning None if a pending signal must be dispatched.
///
/// # Safety
/// The caller keeps the entire source range live until the syscall returns. The
/// kernel reads the range directly, including file-backed pages that can change.
pub(crate) unsafe fn try_write(
    fd: i32,
    data: *const u8,
    length: usize,
    offset: Option<libc::off_t>,
) -> Result<Option<usize>> {
    crate::initialize_io();
    #[cfg(target_os = "macos")]
    let length = if offset.is_none() {
        length.min(i32::MAX as usize)
    } else {
        length
    };
    // SAFETY: both syscalls read at most length bytes and retain no pointer.
    let count = unsafe {
        match offset {
            Some(offset) => libc::pwrite(fd, data.cast(), length, offset),
            None => libc::write(fd, data.cast(), length),
        }
    };
    transferred(count)
}

/// Return a new non-inheritable descriptor for the same open file description.
pub(crate) fn dup(fd: i32) -> Result<i32> {
    // SAFETY: F_DUPFD_CLOEXEC takes the integer lower bound for the new fd.
    checked(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) })
}

/// Duplicate onto a specified number. POSIX dup2 preserves close-on-exec for
/// identical numbers; Linux dup3 rejects identical numbers with EINVAL.
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_dup2(fd: Word, target: Word, inheritable: Word) -> Word {
    finish(
        (|| {
            let (fd, target) = (c_int(fd)?, c_int(target)?);
            let inherit = c_int(inheritable)? != 0;
            dup2(fd, target, inherit).map(|fd| Int::from_usize(fd as usize).into_raw())
        })(),
        0,
    )
}

/// Replace the target descriptor, setting or clearing close-on-exec as requested.
pub(crate) fn dup2(fd: i32, target: i32, inherit: bool) -> Result<i32> {
    // SAFETY: both calls validate the supplied descriptor numbers.
    let result = unsafe {
        #[cfg(target_os = "linux")]
        if !inherit {
            libc::dup3(fd, target, libc::O_CLOEXEC)
        } else {
            libc::dup2(fd, target)
        }
        #[cfg(not(target_os = "linux"))]
        libc::dup2(fd, target)
    };
    let result = checked(result)?;
    #[cfg(not(target_os = "linux"))]
    if !inherit && let Err(error) = set_cloexec(result) {
        // SAFETY: release the duplicated descriptor if setup failed.
        unsafe { libc::close(result) };
        return Err(error);
    }
    Ok(result)
}

#[cfg(not(target_os = "linux"))]
fn set_cloexec(fd: i32) -> Result<()> {
    // SAFETY: F_SETFD takes the integer descriptor flags.
    checked(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) }).map(|_| ())
}

/// Return two non-inheritable descriptors. The caller allocates the tuple
/// before creating the pipe so a failed tuple allocation leaks neither end.
///
/// # Safety
/// The caller supplies two writable word slots in a fresh tuple.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_pipe(out: *mut Word) {
    // SAFETY: the caller supplies the two uninitialized integer slots.
    finish(unsafe { write_fd_pair(out, pipe(libc::O_CLOEXEC)) }, ());
}

/// Atomically create a pipe with the caller's flags, including inheritable ends for zero.
///
/// # Safety
/// The caller supplies two writable word slots in a fresh tuple.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_pipe2(out: *mut Word, flags: Word) {
    // SAFETY: no descriptor is published until both ends were created successfully.
    finish(
        unsafe { write_fd_pair(out, c_int(flags).and_then(pipe)) },
        (),
    );
}

/// Return a pseudoterminal master and slave, both non-inheritable.
///
/// # Safety
/// The caller supplies two writable word slots in a fresh tuple.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_openpty(out: *mut Word) {
    // SAFETY: both slots belong to the caller's unpublished tuple.
    finish(unsafe { write_fd_pair(out, openpty()) }, ());
}

/// Initialize the caller's two tuple slots after successfully opening the descriptor pair.
unsafe fn write_fd_pair(out: *mut Word, fds: Result<[i32; 2]>) -> Result<()> {
    let fds = fds?;
    for (index, fd) in fds.into_iter().enumerate() {
        // SAFETY: each initialized slot takes one immediate integer.
        unsafe {
            out.add(index)
                .write(Int::from_usize(fd as usize).into_raw())
        };
    }
    Ok(())
}

/// Open a terminal pair and retain ownership until both ends are marked close-on-exec.
pub(crate) fn openpty() -> Result<[i32; 2]> {
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: both output slots are writable. Null optional parameters select terminal defaults.
    checked(unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    })?;
    // SAFETY: openpty succeeded and transferred two distinct open descriptors.
    let pair = unsafe { [OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)] };
    for fd in &pair {
        INHERITABLE.update(fd.as_raw_fd(), false)?;
    }
    Ok(pair.map(OwnedFd::into_raw_fd))
}

/// Open a non-inheritable PTY master.
#[cfg(target_os = "linux")]
pub(crate) fn posix_openpt(flags: i32) -> Result<i32> {
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
    // SAFETY: posix_openpt takes integer flags and transfers a new descriptor on success.
    let fd = checked(unsafe { libc::posix_openpt(flags | libc::O_CLOEXEC) })?;
    // SAFETY: checked success gives us sole ownership of the open master.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    INHERITABLE.update(fd.as_raw_fd(), false)?;
    Ok(fd.into_raw_fd())
}

/// Return both descriptors after establishing the requested flags on each end.
pub(crate) fn pipe(flags: libc::c_int) -> Result<[i32; 2]> {
    let mut fds = [-1; 2];
    // SAFETY: both pipe variants initialize the two writable int slots.
    let result = unsafe {
        #[cfg(target_os = "linux")]
        {
            libc::pipe2(fds.as_mut_ptr(), flags)
        }
        #[cfg(not(target_os = "linux"))]
        {
            libc::pipe(fds.as_mut_ptr())
        }
    };
    checked(result)?;
    // WASI has no exec, so O_CLOEXEC is 0 there and there is nothing to set.
    #[cfg(not(any(target_os = "linux", target_os = "wasi")))]
    if flags & libc::O_CLOEXEC != 0
        && let Err(error) = set_cloexec(fds[0]).and_then(|()| set_cloexec(fds[1]))
    {
        // SAFETY: the fresh pipe owns both descriptors until publication.
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        return Err(error);
    }
    Ok(fds)
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_isatty(fd: Word) -> i32 {
    finish(c_int(fd).map(|fd| i32::from(isatty(fd))), 0)
}

/// Read the foreground process group associated with a terminal descriptor.
#[cfg(target_os = "linux")]
pub(crate) fn tcgetpgrp(fd: i32) -> Result<libc::pid_t> {
    // SAFETY: tcgetpgrp borrows the descriptor and reports failure through errno.
    checked(unsafe { libc::tcgetpgrp(fd) })
}

/// Set the foreground process group on the borrowed terminal descriptor.
#[cfg(target_os = "linux")]
pub(crate) fn tcsetpgrp(fd: i32, pgid: libc::pid_t) -> Result<()> {
    // SAFETY: tcsetpgrp takes two integers and reports failures through errno.
    checked(unsafe { libc::tcsetpgrp(fd, pgid) }).map(|_| ())
}

/// Resolve a terminal descriptor with Linux's reentrant, caller-buffer interface.
#[cfg(target_os = "linux")]
pub(crate) fn ttyname(fd: i32) -> Result<Vec<u8>> {
    // SAFETY: this sysconf selector takes no pointers.
    let size = unsafe { libc::sysconf(libc::_SC_TTY_NAME_MAX) };
    if size == -1 {
        return Err(errno_error(io::Error::last_os_error()));
    }
    let mut bytes = Vec::<u8>::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(|_| Error::memory_error())?;
    bytes.resize(size as usize, 0);
    // SAFETY: libc checks the borrowed fd and writes at most the supplied buffer length.
    let status = unsafe { libc::ttyname_r(fd, bytes.as_mut_ptr().cast(), bytes.len()) };
    if status != 0 {
        return Err(errno_error(io::Error::from_raw_os_error(status)));
    }
    // SAFETY: ttyname_r NUL-terminates the returned device name on success.
    let name = unsafe { CStr::from_ptr(bytes.as_ptr().cast()) };
    bytes.truncate(name.to_bytes().len());
    Ok(bytes)
}

/// Return the raw slave pathname supplied by the Linux PTY interface.
#[cfg(target_os = "linux")]
pub(crate) fn ptsname(fd: i32) -> io::Result<Vec<u8>> {
    let mut name = [0; libc::PATH_MAX as usize + 1];
    // SAFETY: the writable buffer spans the supplied length. On success libc NUL-terminates it.
    let status = unsafe { libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    // SAFETY: the successful call initialized a NUL-terminated name in this buffer.
    Ok(unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes().to_vec())
}

/// Resolve a file descriptor, reporting a bool warning at the calling source location.
///
/// # Safety
/// When a bool was supplied, both strings are rooted and line is a tagged integer.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_ptsname(
    fd: Word,
    module: *const Str,
    filename: *const Str,
    line: Word,
) -> *const Str {
    let result = (|| {
        if !module.is_null() {
            // SAFETY: the caller keeps both source strings alive through validation.
            let (module, filename) = unsafe { (&*module, &*filename) };
            super::runtime_warning(
                module,
                filename,
                (line >> 1) as isize,
                "bool is used as a file descriptor",
            )?;
        }
        let fd = super::readiness::checked_fd(c_int(fd)?)?;
        let name = ptsname(fd).map_err(errno_error)?;
        let name = crate::sys::filesystem_codec()?.decode(&name, None)?;
        super::text::try_owned_string(&name).map(StrOwner::into_raw)
    })();
    finish(result, std::ptr::null())
}

/// Return the foreground process group as a tagged integer.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_tcgetpgrp(fd: Word) -> Word {
    finish(
        c_int(fd)
            .and_then(tcgetpgrp)
            .map(|group| Int::from_usize(group as usize).into_raw()),
        0,
    )
}

/// Convert both Python integers before changing the foreground group.
#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_tcsetpgrp(fd: Word, pgid: Word) {
    finish(c_int(fd).and_then(|fd| tcsetpgrp(fd, c_int(pgid)?)), ());
}

/// A terminal follows UTF-8 mode or the current character locale. Other fds have no encoding.
pub(crate) fn device_encoding(fd: i32) -> Option<std::borrow::Cow<'static, str>> {
    isatty(fd).then(|| crate::sys::file_encoding(None))
}

/// Return an owned optional text word (zero for a non-terminal).
#[unsafe(no_mangle)]
pub extern "C" fn imre_os_device_encoding(fd: Word) -> Word {
    finish(
        c_int(fd).and_then(|fd| match device_encoding(fd) {
            None => Ok(0),
            Some(std::borrow::Cow::Borrowed(name)) => {
                Ok(StrOwner::into_raw(crate::sys::canonical(name)) as Word)
            }
            Some(std::borrow::Cow::Owned(name)) => {
                super::text::try_owned_string(&name).map(|owner| StrOwner::into_raw(owner) as Word)
            }
        }),
        0,
    )
}

/// Return false for both non-terminals and invalid descriptors.
pub(crate) fn isatty(fd: i32) -> bool {
    // SAFETY: isatty checks the descriptor and retains no pointers.
    unsafe { libc::isatty(fd) != 0 }
}

pub(crate) struct Flag {
    get: i32,
    set: i32,
    mask: i32,
}
pub(crate) const BLOCKING: Flag = Flag {
    get: libc::F_GETFL,
    set: libc::F_SETFL,
    mask: libc::O_NONBLOCK,
};
pub(crate) const INHERITABLE: Flag = Flag {
    get: libc::F_GETFD,
    set: libc::F_SETFD,
    mask: libc::FD_CLOEXEC,
};

impl Flag {
    fn get(&self, fd: i32) -> Result<i32> {
        // SAFETY: F_GETFL and F_GETFD take no third argument and validate the fd.
        checked(unsafe { libc::fcntl(fd, self.get) })
    }

    /// Read the Python-facing flag, which is the inverse of its kernel mask.
    pub(crate) fn enabled(&self, fd: i32) -> Result<bool> {
        Ok(self.get(fd)? & self.mask == 0)
    }

    /// Change only this flag, preserving all unrelated descriptor or status flags.
    pub(crate) fn update(&self, fd: i32, enabled: bool) -> Result<()> {
        let old = self.get(fd)?;
        let new = if enabled {
            old & !self.mask
        } else {
            old | self.mask
        };
        if new != old {
            // SAFETY: both commands accept an integer set of flags, preserving
            // every unrelated flag observed above.
            checked(unsafe { libc::fcntl(fd, self.set, new) })?;
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_get_blocking(fd: Word) -> i32 {
    finish(
        c_int(fd).and_then(|fd| BLOCKING.enabled(fd)).map(i32::from),
        0,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_set_blocking(fd: Word, value: Word) {
    finish(
        c_int(fd).and_then(|fd| BLOCKING.update(fd, c_int(value)? != 0)),
        (),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_get_inheritable(fd: Word) -> i32 {
    finish(
        c_int(fd)
            .and_then(|fd| INHERITABLE.enabled(fd))
            .map(i32::from),
        0,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_os_set_inheritable(fd: Word, value: Word) {
    finish(
        c_int(fd).and_then(|fd| INHERITABLE.update(fd, c_int(value)? != 0)),
        (),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn waitpid_observes_a_live_child_and_reaps_its_raw_exit_status() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read release; exit 37"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let dispatch = || Ok::<(), Error>(());
        let early = waitpid(pid, libc::WNOHANG, dispatch);
        // Closing the only writer guarantees the shell can finish even if an assertion fails.
        drop(child.stdin.take());
        let exited = waitpid(pid, 0, dispatch);
        let already_reaped = waitpid(pid, libc::WNOHANG, dispatch);
        // Reap through the owning handle if the runtime failed to do so.
        let cleanup = child.wait();

        assert_eq!(early.map_err(|error| error.into_parts().0).unwrap(), [0, 0]);
        assert_eq!(
            exited.map_err(|error| error.into_parts().0).unwrap(),
            [pid, 37 << 8]
        );
        assert_eq!(
            already_reaped.unwrap_err().into_parts().0,
            "ChildProcessError"
        );
        assert_eq!(cleanup.unwrap_err().raw_os_error(), Some(libc::ECHILD));
    }
}
