//! POSIX items missing from wasi-libc, with Linux (x86_64) values.
//!
//! Values that could collide with wasi-libc's own numbering are moved:
//! `POLLPRI` (wasi uses 0x2 for `POLLOUT`) and `ESHUTDOWN`. Functions either
//! fail with `ENOSYS` or return a constant that a WASI process honestly has
//! (uid 0, no supplementary groups, hostname `localhost`).

use core::ffi::{c_char, c_int, c_uint, c_ushort, c_void};
use libc::{ENOSYS, gid_t, mode_t, pid_t, sigset_t, size_t, ssize_t, uid_t};

pub type socklen_t = u32;
pub type sa_family_t = u16;
pub type in_port_t = u16;
pub type in_addr_t = u32;
pub type id_t = c_uint;
pub type idtype_t = c_uint;
pub type sighandler_t = size_t;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct in_addr {
    pub s_addr: in_addr_t,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct in6_addr {
    pub s6_addr: [u8; 16],
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sockaddr {
    pub sa_family: sa_family_t,
    pub sa_data: [c_char; 14],
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sockaddr_in {
    pub sin_family: sa_family_t,
    pub sin_port: in_port_t,
    pub sin_addr: in_addr,
    pub sin_zero: [u8; 8],
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sockaddr_in6 {
    pub sin6_family: sa_family_t,
    pub sin6_port: in_port_t,
    pub sin6_flowinfo: u32,
    pub sin6_addr: in6_addr,
    pub sin6_scope_id: u32,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sockaddr_un {
    pub sun_family: sa_family_t,
    pub sun_path: [c_char; 108],
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct sockaddr_storage {
    pub ss_family: sa_family_t,
    __ss_pad2: [u8; 118],
    __ss_align: u64,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct addrinfo {
    pub ai_flags: c_int,
    pub ai_family: c_int,
    pub ai_socktype: c_int,
    pub ai_protocol: c_int,
    pub ai_addrlen: socklen_t,
    pub ai_addr: *mut sockaddr,
    pub ai_canonname: *mut c_char,
    pub ai_next: *mut addrinfo,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct hostent {
    pub h_name: *mut c_char,
    pub h_aliases: *mut *mut c_char,
    pub h_addrtype: c_int,
    pub h_length: c_int,
    pub h_addr_list: *mut *mut c_char,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct servent {
    pub s_name: *mut c_char,
    pub s_aliases: *mut *mut c_char,
    pub s_port: c_int,
    pub s_proto: *mut c_char,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct if_nameindex {
    pub if_index: c_uint,
    pub if_name: *mut c_char,
}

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

pub const AF_UNSPEC: c_int = 0;
pub const AF_UNIX: c_int = 1;
pub const AF_INET: c_int = 2;
pub const AF_INET6: c_int = 10;
pub const SOCK_STREAM: c_int = 1;
pub const SOCK_DGRAM: c_int = 2;
pub const SOCK_RAW: c_int = 3;
pub const SOCK_RDM: c_int = 4;
pub const SOCK_SEQPACKET: c_int = 5;
pub const IPPROTO_TCP: c_int = 6;
pub const IPPROTO_UDP: c_int = 17;
pub const IPPROTO_IPV6: c_int = 41;
pub const IPV6_V6ONLY: c_int = 26;
pub const TCP_NODELAY: c_int = 1;
pub const SO_REUSEADDR: c_int = 2;
pub const SO_ERROR: c_int = 4;
pub const SO_SNDBUF: c_int = 7;
pub const SO_RCVBUF: c_int = 8;
pub const SO_LINGER: c_int = 13;
pub const SO_REUSEPORT: c_int = 15;
pub const SOMAXCONN: c_int = 4096;
pub const SHUT_RD: c_int = 0;
pub const SHUT_WR: c_int = 1;
pub const SHUT_RDWR: c_int = 2;
pub const MSG_OOB: c_int = 0x1;
pub const MSG_PEEK: c_int = 0x2;
pub const MSG_DONTROUTE: c_int = 0x4;
pub const MSG_CTRUNC: c_int = 0x8;
pub const MSG_TRUNC: c_int = 0x20;
pub const MSG_DONTWAIT: c_int = 0x40;
pub const MSG_EOR: c_int = 0x80;
pub const MSG_WAITALL: c_int = 0x100;
pub const MSG_NOSIGNAL: c_int = 0x4000;
pub const AI_PASSIVE: c_int = 0x1;
pub const AI_NUMERICHOST: c_int = 0x4;
pub const AI_NUMERICSERV: c_int = 0x400;
pub const EAI_NONAME: c_int = -2;
pub const EAI_NODATA: c_int = -5;
pub const EAI_SERVICE: c_int = -8;
pub const EAI_SYSTEM: c_int = -11;
pub const NI_NUMERICHOST: c_int = 1;
pub const NI_NUMERICSERV: c_int = 2;
pub const NI_NOFQDN: c_int = 4;
pub const NI_NAMEREQD: c_int = 8;
pub const NI_DGRAM: c_int = 16;
pub const NI_MAXHOST: c_int = 1025;
pub const IF_NAMESIZE: usize = 16;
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

enosys! {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int = -1;
    fn socketpair(domain: c_int, ty: c_int, protocol: c_int, sv: *mut c_int) -> c_int = -1;
    fn bind(socket: c_int, address: *const sockaddr, len: socklen_t) -> c_int = -1;
    fn connect(socket: c_int, address: *const sockaddr, len: socklen_t) -> c_int = -1;
    fn listen(socket: c_int, backlog: c_int) -> c_int = -1;
    fn accept(socket: c_int, address: *mut sockaddr, len: *mut socklen_t) -> c_int = -1;
    fn getpeername(socket: c_int, address: *mut sockaddr, len: *mut socklen_t) -> c_int = -1;
    fn getsockname(socket: c_int, address: *mut sockaddr, len: *mut socklen_t) -> c_int = -1;
    fn getsockopt(socket: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut socklen_t) -> c_int = -1;
    fn setsockopt(socket: c_int, level: c_int, name: c_int, value: *const c_void, len: socklen_t) -> c_int = -1;
    fn recvfrom(socket: c_int, buf: *mut c_void, len: size_t, flags: c_int, address: *mut sockaddr, address_len: *mut socklen_t) -> ssize_t = -1;
    fn sendto(socket: c_int, buf: *const c_void, len: size_t, flags: c_int, address: *const sockaddr, address_len: socklen_t) -> ssize_t = -1;
    fn getnameinfo(sa: *const sockaddr, salen: socklen_t, host: *mut c_char, hostlen: socklen_t, serv: *mut c_char, servlen: socklen_t, flags: c_int) -> c_int = EAI_SYSTEM;
    fn getaddrinfo(node: *const c_char, service: *const c_char, hints: *const addrinfo, res: *mut *mut addrinfo) -> c_int = EAI_SYSTEM;
    fn if_nameindex() -> *mut if_nameindex = core::ptr::null_mut();
    fn if_indextoname(index: c_uint, name: *mut c_char) -> *mut c_char = core::ptr::null_mut();
    fn if_nametoindex(name: *const c_char) -> c_uint = 0;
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

pub unsafe extern "C" fn freeaddrinfo(_res: *mut addrinfo) {}
pub unsafe extern "C" fn if_freenameindex(_ptr: *mut if_nameindex) {}

pub unsafe extern "C" fn gai_strerror(_code: c_int) -> *const c_char {
    c"name resolution is unavailable on WASI".as_ptr()
}
pub unsafe extern "C" fn hstrerror(_code: c_int) -> *const c_char {
    c"host lookup is unavailable on WASI".as_ptr()
}

pub unsafe extern "C" fn sigemptyset(set: *mut sigset_t) -> c_int {
    // SAFETY: the caller passes a writable sigset_t, as for libc's sigemptyset.
    unsafe { *set = 0 };
    0
}

/// A WASI process has one implicit identity.
pub extern "C" fn getuid() -> uid_t {
    0
}
pub extern "C" fn geteuid() -> uid_t {
    0
}
pub extern "C" fn getgid() -> gid_t {
    0
}
pub extern "C" fn getegid() -> gid_t {
    0
}
pub unsafe extern "C" fn getgroups(_max: c_int, _groups: *mut gid_t) -> c_int {
    0
}
/// WASI has no permission bits to mask; report the conventional default.
pub extern "C" fn umask(_mask: mode_t) -> mode_t {
    0o022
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
        copy_c(u.release.as_mut_ptr(), 65, c"preview1");
        copy_c(u.version.as_mut_ptr(), 65, c"");
        copy_c(u.machine.as_mut_ptr(), 65, c"wasm32");
        copy_c(u.domainname.as_mut_ptr(), 65, c"");
    }
    0
}
