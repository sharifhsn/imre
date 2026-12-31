//! POSIX changes to directory entries. Validate all paths and directory
//! descriptors before the operation, retaining the original names on error.

use super::{c_int, directory_fd, errno_with_filenames, finish, syscall_path};
use std::io;

/// Query a descriptor without constructing a Rust owner from its number.
/// The caller decides which failures (if any) are converted to false.
pub(in crate::objects) fn descriptor_status(fd: i32) -> io::Result<libc::stat> {
    let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fstat accepts any descriptor number and initializes the
    // provided status on success.
    unsafe {
        if libc::fstat(fd, status.as_mut_ptr()) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status.assume_init())
    }
}

/// # Safety
/// The nonzero union word is an exact str, bytes or path owner.
unsafe fn path(word: usize, function: &str) -> super::Result<(std::ffi::CString, super::Filename)> {
    let tag = match word & 7 {
        0 => 0,
        1 => 1,
        6 => 2,
        _ => unreachable!(),
    };
    // SAFETY: the compiler roots the payload according to its union tag.
    unsafe { syscall_path((word & !7) as *const (), tag, function, "path") }
}

/// # Safety
/// The caller roots an optional union of str, bytes, Path and int. The test
/// is 0 for existence, 1 for a regular file and 2 for a directory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_path_test(word: usize, test: u32) -> u32 {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let result = (|| {
        if word == 0 {
            return Err(super::Error::new(
                super::Kind::TypeError,
                "stat: path should be string, bytes, os.PathLike or integer, not NoneType",
            ));
        }
        let mode = if word & 7 == 7 {
            // SAFETY: the union owner keeps the decoded integer live.
            let integer = unsafe { super::Int::borrow(crate::objects::unions::member(word).0) };
            let fd = super::directory_fd_number(&integer)?;
            descriptor_status(fd).map(|s| s.st_mode)
        } else {
            // SAFETY: absence and integer tags were handled above.
            let (name, _) = match unsafe { path(word, "stat") } {
                Ok(name) => name,
                Err(err) if err.is_kind(super::Kind::ValueError) => return Ok(0),
                Err(err) => return Err(err),
            };
            super::metadata(std::ffi::OsStr::from_bytes(name.as_bytes()), true)
                .map(|s| s.mode() as libc::mode_t)
        };
        Ok(u32::from(mode.is_ok_and(|mode| match test {
            0 => true,
            1 => mode & libc::S_IFMT == libc::S_IFREG,
            2 => mode & libc::S_IFMT == libc::S_IFDIR,
            _ => unreachable!(),
        })))
    })();
    finish(result, 0)
}

/// # Safety
/// The caller roots the optional path union, mode and optional dir_fd.
/// access() rejects an integer path even when stat() accepts it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_access(
    word: usize,
    mode: usize,
    directory: usize,
    effective: bool,
    follow: bool,
) -> u32 {
    let result = (|| {
        if word == 0 || word & 7 == 7 {
            let name = if word == 0 { "NoneType" } else { "int" };
            return Err(super::Error::new(
                super::Kind::TypeError,
                format!("access: path should be string, bytes or os.PathLike, not {name}"),
            ));
        }
        // SAFETY: the remaining tag is a rooted path, str or bytes.
        let (name, _) = unsafe { path(word, "access") }?;
        let mode = c_int(mode)?;
        // SAFETY: directory is a rooted optional integer.
        let fd = unsafe { directory_fd(directory) }?;
        let mut flags = if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW };
        if effective {
            flags |= libc::AT_EACCESS;
        }
        // SAFETY: name is NUL-terminated. POSIX access reports false on all
        // syscall failures, including inaccessible parent directories.
        let found = unsafe { libc::faccessat(fd, name.as_ptr(), mode, flags) == 0 };
        Ok(u32::from(found))
    })();
    finish(result, 0)
}

/// # Safety
/// The caller roots a str or bytes spelling, an integer mode and an
/// optional directory descriptor. A zero directory word denotes None.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_chmod(path: *const (), tag: u32, mode: usize, dir: usize) {
    let result = (|| {
        // SAFETY: the indicated path spelling remains live through conversion.
        let (path, name) = unsafe { syscall_path(path, tag, "chmod", "path") }?;
        let mode = c_int(mode)? as libc::mode_t;
        // SAFETY: dir is a rooted, nullable integer.
        let dir = unsafe { directory_fd(dir) }?;
        // SAFETY: the converted path is NUL-terminated. The kernel validates
        // the descriptor and follows the final symlink by default.
        if unsafe { libc::fchmodat(dir, path.as_ptr(), mode, 0) } < 0 {
            return Err(errno_with_filenames(
                io::Error::last_os_error(),
                Some(name),
                None,
            ));
        }
        Ok(())
    })();
    finish(result, ());
}

/// # Safety
/// Both path operands are rooted str or bytes of the given tags. The
/// source and destination directories are independent optional integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_os_rename(
    src: *const (),
    src_tag: u32,
    dst: *const (),
    dst_tag: u32,
    src_dir: usize,
    dst_dir: usize,
    replace: bool,
) {
    let function = if replace { "replace" } else { "rename" };
    let result = (|| {
        // SAFETY: the generated caller keeps both independently typed owners
        // and both directory arguments alive until this operation returns.
        let (src, first) = unsafe { syscall_path(src, src_tag, function, "src") }?;
        // SAFETY: dst_tag describes the independently rooted second owner.
        let (dst, second) = unsafe { syscall_path(dst, dst_tag, function, "dst") }?;
        // SAFETY: both directory arguments are live optional int words.
        let (src_dir, dst_dir) = unsafe { (directory_fd(src_dir)?, directory_fd(dst_dir)?) };
        // SAFETY: both paths are NUL-terminated. A single renameat gives
        // POSIX replacement semantics without a preliminary unlink or copy.
        if unsafe { libc::renameat(src_dir, src.as_ptr(), dst_dir, dst.as_ptr()) } < 0 {
            return Err(errno_with_filenames(
                io::Error::last_os_error(),
                Some(first),
                Some(second),
            ));
        }
        Ok(())
    })();
    finish(result, ());
}
