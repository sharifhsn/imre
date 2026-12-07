//! `tm` and `stat` with their Linux field names.
//!
//! wasi-libc has the same members under other names (`__tm_gmtoff`,
//! `st_mtim.tv_nsec`, ...). These mirrors keep its exact layout, which the
//! size and offset assertions check, and redeclare the C functions that take
//! them. They are re-exported by name, so they override the `libc` glob.

use core::ffi::{c_char, c_int, c_long, c_longlong, c_uint};
use core::mem::{offset_of, size_of};
use libc::{blkcnt_t, dev_t, gid_t, ino_t, mode_t, nlink_t, off_t, size_t, time_t, uid_t};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct tm {
    pub tm_sec: c_int,
    pub tm_min: c_int,
    pub tm_hour: c_int,
    pub tm_mday: c_int,
    pub tm_mon: c_int,
    pub tm_year: c_int,
    pub tm_wday: c_int,
    pub tm_yday: c_int,
    pub tm_isdst: c_int,
    pub tm_gmtoff: c_long,
    pub tm_zone: *const c_char,
    __tm_nsec: c_int,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct stat {
    pub st_dev: dev_t,
    pub st_ino: ino_t,
    pub st_nlink: nlink_t,
    pub st_mode: mode_t,
    pub st_uid: uid_t,
    pub st_gid: gid_t,
    __pad0: c_uint,
    pub st_rdev: dev_t,
    pub st_size: off_t,
    pub st_blksize: libc::blksize_t,
    pub st_blocks: blkcnt_t,
    pub st_atime: time_t,
    pub st_atime_nsec: c_long,
    pub st_mtime: time_t,
    pub st_mtime_nsec: c_long,
    pub st_ctime: time_t,
    pub st_ctime_nsec: c_long,
    __reserved: [c_longlong; 3],
}

const _: () = assert!(
    size_of::<tm>() == size_of::<libc::tm>()
        && offset_of!(tm, tm_gmtoff) == offset_of!(libc::tm, __tm_gmtoff)
        && offset_of!(tm, tm_zone) == offset_of!(libc::tm, __tm_zone)
        && size_of::<stat>() == size_of::<libc::stat>()
        && offset_of!(stat, st_size) == offset_of!(libc::stat, st_size)
        && offset_of!(stat, st_atime) == offset_of!(libc::stat, st_atim)
        && offset_of!(stat, st_mtime) == offset_of!(libc::stat, st_mtim)
        && offset_of!(stat, st_ctime) == offset_of!(libc::stat, st_ctim)
);

unsafe extern "C" {
    pub fn mktime(tm: *mut tm) -> time_t;
    pub fn timegm(tm: *mut tm) -> time_t;
    pub fn gmtime_r(time: *const time_t, result: *mut tm) -> *mut tm;
    pub fn localtime_r(time: *const time_t, result: *mut tm) -> *mut tm;
    pub fn asctime_r(tm: *const tm, buf: *mut c_char) -> *mut c_char;
    pub fn strftime(s: *mut c_char, max: size_t, format: *const c_char, tm: *const tm) -> size_t;
    pub fn stat(path: *const c_char, buf: *mut stat) -> c_int;
    pub fn lstat(path: *const c_char, buf: *mut stat) -> c_int;
    pub fn fstat(fd: c_int, buf: *mut stat) -> c_int;
    pub fn fstatat(dirfd: c_int, path: *const c_char, buf: *mut stat, flags: c_int) -> c_int;
}
