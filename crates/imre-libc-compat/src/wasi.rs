//! POSIX items missing from wasi-libc, with Linux (x86_64) values.
//!
//! Values that could collide with wasi-libc's own numbering are moved:
//! `POLLPRI` (wasi uses 0x2 for `POLLOUT`) and `ESHUTDOWN`. Functions either
//! fail with `ENOSYS` or return a constant that a WASI process honestly has
//! (uid 0, no supplementary groups, hostname `localhost`).

use core::ffi::{c_char, c_int, c_uint, c_ushort, c_void};
use libc::{ENOSYS, gid_t, mode_t, pid_t, sigset_t, size_t, ssize_t, uid_t};

pub type id_t = c_uint;
pub type idtype_t = c_uint;
pub type sighandler_t = size_t;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct winsize {
    pub ws_row: c_ushort,
    pub ws_col: c_ushort,
    pub ws_xpixel: c_ushort,
    pub ws_ypixel: c_ushort,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sigaction {
    pub sa_sigaction: sighandler_t,
    pub sa_mask: sigset_t,
    pub sa_flags: c_int,
    pub sa_restorer: Option<extern "C" fn()>,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct siginfo_t {
    pub si_signo: c_int,
    pub si_errno: c_int,
    pub si_code: c_int,
    _pad: [c_int; 29],
}

impl siginfo_t {
    pub unsafe fn si_pid(&self) -> pid_t {
        self._pad[1]
    }
    pub unsafe fn si_status(&self) -> c_int {
        self._pad[3]
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct utsname {
    pub sysname: [c_char; 65],
    pub nodename: [c_char; 65],
    pub release: [c_char; 65],
    pub version: [c_char; 65],
    pub machine: [c_char; 65],
    pub domainname: [c_char; 65],
}

/// Linux uses 108; WASI's errno table ends far below that.
pub const ESHUTDOWN: c_int = 108;
pub const F_DUPFD_CLOEXEC: c_int = 1030;
pub const PATH_MAX: c_int = 4096;
pub const PIPE_BUF: usize = 4096;
/// Linux uses 0x2, which is `POLLOUT` on WASI; no WASI poll flag uses 0x400.
pub const POLLPRI: libc::c_short = 0x400;
pub const SEEK_DATA: c_int = 3;
pub const SEEK_HOLE: c_int = 4;
pub const P_PID: idtype_t = 1;
pub const WNOHANG: c_int = 1;
pub const WEXITED: c_int = 4;
pub const WNOWAIT: c_int = 0x0100_0000;

// Linux wait-status decoding. No WASI call produces a status; these keep the
// shared code that decodes `waitpid` results compiling unchanged.
pub use wait_status::*;
#[allow(non_snake_case)]
mod wait_status {
    use libc::c_int;

    pub const fn WIFEXITED(status: c_int) -> bool {
        status & 0x7f == 0
    }
    pub const fn WEXITSTATUS(status: c_int) -> c_int {
        (status >> 8) & 0xff
    }
    pub const fn WIFSIGNALED(status: c_int) -> bool {
        ((status & 0x7f) + 1) as i8 >= 2
    }
    pub const fn WTERMSIG(status: c_int) -> c_int {
        status & 0x7f
    }
    pub const fn WIFSTOPPED(status: c_int) -> bool {
        status & 0xff == 0x7f
    }
    pub const fn WSTOPSIG(status: c_int) -> c_int {
        WEXITSTATUS(status)
    }
}
pub const RUSAGE_SELF: c_int = 0;
pub const SA_RESTART: c_int = 0x1000_0000;
pub const SIG_DFL: sighandler_t = 0;
pub const SIG_IGN: sighandler_t = 1;
pub const SIG_ERR: sighandler_t = !0;
pub const SA_ONSTACK: c_int = 0x0800_0000;
pub const SIGHUP: c_int = 1;
pub const SIGINT: c_int = 2;
pub const SIGQUIT: c_int = 3;
pub const SIGILL: c_int = 4;
pub const SIGTRAP: c_int = 5;
pub const SIGABRT: c_int = 6;
pub const SIGIOT: c_int = 6;
pub const SIGBUS: c_int = 7;
pub const SIGFPE: c_int = 8;
pub const SIGKILL: c_int = 9;
pub const SIGUSR1: c_int = 10;
pub const SIGSEGV: c_int = 11;
pub const SIGUSR2: c_int = 12;
pub const SIGPIPE: c_int = 13;
pub const SIGALRM: c_int = 14;
pub const SIGTERM: c_int = 15;
pub const SIGCHLD: c_int = 17;
pub const SIGCONT: c_int = 18;
pub const SIGSTOP: c_int = 19;
pub const SIGTSTP: c_int = 20;
pub const SIGTTIN: c_int = 21;
pub const SIGTTOU: c_int = 22;
pub const SIGURG: c_int = 23;
pub const SIGXCPU: c_int = 24;
pub const SIGXFSZ: c_int = 25;
pub const SIGVTALRM: c_int = 26;
pub const SIGPROF: c_int = 27;
pub const SIGWINCH: c_int = 28;
pub const SIGIO: c_int = 29;
pub const SIGSYS: c_int = 31;
/// `ioctl` takes an `int` request on WASI.
pub const TIOCGWINSZ: c_int = 0x5413;
pub const LC_CTYPE_MASK: c_int = 1 << libc::LC_CTYPE;
pub const _CS_PATH: c_int = 0;
pub const RTLD_DEFAULT: *mut c_void = core::ptr::null_mut();

#[inline]
fn fail<T>(value: T) -> T {
    // SAFETY: wasi-libc's errno is a plain thread-local int.
    unsafe { *libc::__errno_location() = ENOSYS };
    value
}

macro_rules! enosys {
    ($( fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty = $value:expr; )*) => {$(
        #[allow(unused_variables)]
        pub unsafe extern "C" fn $name($($arg: $ty),*) -> $ret { fail($value) }
    )*};
}

// Sockets: stubs on p1; on p2 and p3 wasi-libc implements them over wasi:sockets.
mod sockets;
pub use sockets::*;

enosys! {
    fn system(command: *const c_char) -> c_int = -1;
    fn fork() -> pid_t = -1;
    fn execv(prog: *const c_char, argv: *const *const c_char) -> c_int = -1;
    fn execve(prog: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int = -1;
    fn waitpid(pid: pid_t, status: *mut c_int, options: c_int) -> pid_t = -1;
    fn waitid(idtype: idtype_t, id: id_t, infop: *mut siginfo_t, options: c_int) -> c_int = -1;
    fn kill(pid: pid_t, sig: c_int) -> c_int = -1;
    fn pipe(fds: *mut c_int) -> c_int = -1;
    fn dup2(src: c_int, dst: c_int) -> c_int = -1;
    fn openpty(master: *mut c_int, slave: *mut c_int, name: *mut c_char, termp: *const c_void, winp: *const winsize) -> c_int = -1;
    fn setsid() -> pid_t = -1;
    fn getsid(pid: pid_t) -> pid_t = -1;
    fn setpgid(pid: pid_t, pgid: pid_t) -> c_int = -1;
    fn sigaction(signum: c_int, act: *const sigaction, oldact: *mut sigaction) -> c_int = -1;
    fn signal(signum: c_int, handler: sighandler_t) -> sighandler_t = SIG_ERR;
    fn pause() -> c_int = -1;
    fn raise(sig: c_int) -> c_int = -1;
    fn setuid(uid: uid_t) -> c_int = -1;
    fn seteuid(uid: uid_t) -> c_int = -1;
    fn setreuid(ruid: uid_t, euid: uid_t) -> c_int = -1;
    fn setgid(gid: gid_t) -> c_int = -1;
    fn setegid(gid: gid_t) -> c_int = -1;
    fn setregid(rgid: gid_t, egid: gid_t) -> c_int = -1;
    fn setgroups(n: size_t, groups: *const gid_t) -> c_int = -1;
    fn getgroups(max: c_int, groups: *mut gid_t) -> c_int = -1;
    fn chown(path: *const c_char, uid: uid_t, gid: gid_t) -> c_int = -1;
    fn lchown(path: *const c_char, uid: uid_t, gid: gid_t) -> c_int = -1;
    fn fchown(fd: c_int, uid: uid_t, gid: gid_t) -> c_int = -1;
    fn fchownat(dirfd: c_int, path: *const c_char, uid: uid_t, gid: gid_t, flags: c_int) -> c_int = -1;
    fn fchmodat(dirfd: c_int, path: *const c_char, mode: mode_t, flags: c_int) -> c_int = -1;
    fn fchdir(fd: c_int) -> c_int = -1;
    fn mkfifo(path: *const c_char, mode: mode_t) -> c_int = -1;
    fn mkfifoat(dirfd: c_int, path: *const c_char, mode: mode_t) -> c_int = -1;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void = core::ptr::null_mut();
    fn confstr(name: c_int, buf: *mut c_char, len: size_t) -> size_t = 0;
}

pub unsafe extern "C" fn sigemptyset(set: *mut sigset_t) -> c_int {
    // SAFETY: the caller passes a writable sigset_t, as for libc's sigemptyset.
    unsafe { *set = 0 };
    0
}

unsafe fn copy_c(dst: *mut c_char, len: usize, src: &core::ffi::CStr) -> bool {
    let bytes = src.to_bytes_with_nul();
    if bytes.len() > len {
        return false;
    }
    // SAFETY: `dst` has `len` writable bytes, and `bytes` fits within them.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr().cast(), dst, bytes.len()) };
    true
}

pub unsafe extern "C" fn gethostname(name: *mut c_char, len: size_t) -> c_int {
    // SAFETY: the caller passes `len` writable bytes at `name`, as for gethostname.
    if unsafe { copy_c(name, len, c"localhost") } {
        0
    } else {
        // SAFETY: errno is this thread's own location.
        unsafe { *libc::__errno_location() = libc::ENAMETOOLONG };
        -1
    }
}

pub unsafe extern "C" fn uname(buf: *mut utsname) -> c_int {
    // SAFETY: the caller passes a writable utsname, as for uname.
    let u = unsafe { &mut *buf };
    // SAFETY: each utsname field is a 65-byte array.
    unsafe {
        copy_c(u.sysname.as_mut_ptr(), 65, c"wasi");
        copy_c(u.nodename.as_mut_ptr(), 65, c"localhost");
        copy_c(
            u.release.as_mut_ptr(),
            65,
            if cfg!(target_env = "p3") {
                c"preview3"
            } else if cfg!(target_env = "p2") {
                c"preview2"
            } else {
                c"preview1"
            },
        );
        copy_c(u.version.as_mut_ptr(), 65, c"");
        copy_c(u.machine.as_mut_ptr(), 65, c"wasm32");
        copy_c(u.domainname.as_mut_ptr(), 65, c"");
    }
    0
}
