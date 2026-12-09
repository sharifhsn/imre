//! Socket items.
//!
//! wasm32-wasip1 has no sockets: every item has its Linux value and every
//! function fails with `ENOSYS`. On wasm32-wasip2 and wasm32-wasip3, wasi-libc
//! implements the BSD socket API over `wasi:sockets` and the `libc` crate binds
//! most of it, with wasi-libc's own numbering; only the items `libc` lacks are
//! defined here, with the values from wasi-libc's wasm32-wasip2 headers (the
//! wasi-sdk 34 wasm32-wasip3 headers give the same values).

#[cfg(target_env = "p1")]
pub use p1::*;
#[cfg(not(target_env = "p1"))]
pub use p2::*;

#[cfg(target_env = "p1")]
mod p1 {
    use super::super::fail;
    use core::ffi::{c_char, c_int, c_uint, c_void};
    use libc::{size_t, ssize_t};

    pub type socklen_t = u32;
    pub type sa_family_t = u16;
    pub type in_port_t = u16;
    pub type in_addr_t = u32;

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
        }

    pub unsafe extern "C" fn freeaddrinfo(_res: *mut addrinfo) {}
    pub unsafe extern "C" fn if_freenameindex(_ptr: *mut if_nameindex) {}

    pub unsafe extern "C" fn gai_strerror(_code: c_int) -> *const c_char {
        c"name resolution is unavailable on WASI".as_ptr()
    }
    pub unsafe extern "C" fn hstrerror(_code: c_int) -> *const c_char {
        c"host lookup is unavailable on WASI".as_ptr()
    }}

#[cfg(not(target_env = "p1"))]
mod p2 {
    use super::super::fail;
    use core::ffi::{c_char, c_int, c_uint};
    use libc::{sa_family_t, sockaddr, socklen_t};

    #[derive(Clone, Copy)]
    #[repr(C)]
    pub struct sockaddr_un {
        pub sun_family: sa_family_t,
        pub sun_path: [c_char; 108],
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

    // wasi-libc wasm32-wasip2 values (sys/socket.h, netdb.h). wasi:sockets
    // supports only AF_INET/AF_INET6 with SOCK_STREAM/SOCK_DGRAM; the others
    // exist so code compiles and fails with an error from libc.
    pub const AF_UNIX: c_int = 3;
    pub const SOCK_RAW: c_int = 3;
    pub const SOCK_RDM: c_int = 4;
    pub const SOCK_SEQPACKET: c_int = 5;
    pub const SO_REUSEPORT: c_int = 15;
    pub const SOMAXCONN: c_int = 128;
    pub const MSG_OOB: c_int = 0x1;
    pub const MSG_DONTROUTE: c_int = 0x4;
    pub const MSG_CTRUNC: c_int = 0x8;
    pub const MSG_TRUNC: c_int = 0x20;
    pub const MSG_DONTWAIT: c_int = 0x40;
    pub const MSG_EOR: c_int = 0x80;
    pub const MSG_WAITALL: c_int = 0x100;
    pub const AI_PASSIVE: c_int = 0x1;
    pub const AI_NUMERICHOST: c_int = 0x4;
    pub const AI_NUMERICSERV: c_int = 0x400;
    pub const EAI_NONAME: c_int = -2;
    pub const EAI_NODATA: c_int = -5;
    pub const EAI_SERVICE: c_int = -8;
    pub const NI_NUMERICHOST: c_int = 1;
    pub const NI_NUMERICSERV: c_int = 2;
    pub const NI_NOFQDN: c_int = 4;
    pub const NI_NAMEREQD: c_int = 8;
    pub const NI_DGRAM: c_int = 16;
    pub const NI_MAXHOST: c_int = 255;
    pub const IF_NAMESIZE: usize = 16;

    unsafe extern "C" {
        pub fn getnameinfo(
            sa: *const sockaddr,
            salen: socklen_t,
            host: *mut c_char,
            hostlen: socklen_t,
            serv: *mut c_char,
            servlen: socklen_t,
            flags: c_int,
        ) -> c_int;
        pub fn hstrerror(code: c_int) -> *const c_char;
    }

    // No socket pairs or interface enumeration in wasi:sockets.
    enosys! {
        fn socketpair(domain: c_int, ty: c_int, protocol: c_int, sv: *mut c_int) -> c_int = -1;
        fn if_nameindex() -> *mut if_nameindex = core::ptr::null_mut();
        fn if_indextoname(index: c_uint, name: *mut c_char) -> *mut c_char = core::ptr::null_mut();
        fn if_nametoindex(name: *const c_char) -> c_uint = 0;
    }

    pub unsafe extern "C" fn if_freenameindex(_ptr: *mut if_nameindex) {}
}
