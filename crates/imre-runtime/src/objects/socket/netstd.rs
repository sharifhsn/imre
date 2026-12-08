//! Typed socket entry points for the surface HTTP clients use.
//!
//! Addresses are exact (str, int) tuples for both Internet families: an IPv6
//! address omits the flow information and scope fields CPython appends.

use super::*;
use crate::objects::netstd::{SocketFile, State, new_object};

/// Keep the descriptor open for a reader created by makefile().
fn acquire_io_ref(socket: &Object) {
    state(socket, |s| s.io_refs += 1);
}

/// Drop a reader's claim; a close requested meanwhile happens now.
pub(crate) fn release_io_ref(socket: &Object) {
    let close = state(socket, |s| {
        s.io_refs = s.io_refs.saturating_sub(1);
        s.io_refs == 0 && std::mem::take(&mut s.close_deferred)
    });
    if close {
        super::tls::discard(socket);
        let _ = state(socket, |s| s.close_fd());
    }
}

/// One strong reference to a socket the caller keeps rooted.
pub(super) fn retain(socket: &Object) -> crate::ObjectOwner {
    // SAFETY: the rooted operand is a live allocation owned by this handle type.
    unsafe {
        crate::ObjectOwner::increment_strong_count(socket);
        crate::ObjectOwner::from_raw(socket)
    }
}

/// Receive application bytes from a stream socket for a buffered reader.
pub(crate) fn stream_recv(socket: &Object, size: usize) -> Result<Vec<u8>> {
    recv(socket, size, 0)
}

/// Encode a host name as CPython's socket functions do (IDNA, no NUL).
fn host_bytes(host: &str, function: &str) -> Result<Vec<u8>> {
    let host = if host.is_ascii() {
        host.as_bytes().to_vec()
    } else {
        super::super::Codec::encode_str(host, "idna", "strict")
            .map_err(|_| Error::new(Kind::TypeError, "encoding of hostname failed"))?
    };
    if host.contains(&0) {
        return Err(Error::new(
            Kind::TypeError,
            format!("{function}() argument 1 must be encoded string without null bytes, not str"),
        ));
    }
    Ok(host)
}

/// # Safety
/// The operand is a rooted tuple with the exact fields (str, int).
unsafe fn host_port(pair: *const usize, name: &str) -> Result<(Vec<u8>, i32)> {
    // SAFETY: the compiler verified and rooted both fields.
    unsafe {
        let host = host_bytes((&**pair.cast::<*const Str>()).as_str(), name)?;
        let port = c_int(*pair.add(1)).map_err(|_| port_error(name))?;
        Ok((host, port))
    }
}

/// Resolve a typed address for a socket of the given family.
///
/// # Safety
/// The operand is a rooted tuple with the exact fields (str, int).
pub(super) unsafe fn unpack_family(
    family: i32,
    pair: *const usize,
    name: &str,
) -> Result<SocketAddress> {
    if family != libc::AF_INET6 {
        // SAFETY: the caller's contract is the same.
        return unsafe { unpack(pair, name) }
            .map(|addr| SocketAddress::Internet(InternetAddress::V4(addr)));
    }
    // SAFETY: the caller's contract is the same.
    let (host, port) = unsafe { host_port(pair, name) }?;
    internet_plan(host, port, true, 0, 0, name)?.resolve(name)
}

/// Build the caller's (str, int) tuple for an address of either family.
///
/// # Safety
/// The descriptor is the static layout of (str, int).
pub(super) unsafe fn internet_tuple(
    layout: *const RecordDescriptor,
    addr: InternetAddress,
) -> Result<*mut usize> {
    let (host, port) = match addr {
        // SAFETY: the caller supplied the exact tuple layout.
        InternetAddress::V4(addr) => return Ok(unsafe { addr_tuple(layout, addr) }),
        InternetAddress::V6(addr) => (ipv6_text(&addr.sin6_addr)?, u16::from_be(addr.sin6_port)),
    };
    let host = crate::StrOwner::try_new(Str::from(host)).map_err(|_| Error::memory_error())?;
    // SAFETY: the descriptor describes (str, int); initialize and transfer both owners.
    unsafe {
        let pair = imre_record_new(layout);
        pair.cast::<*const Str>()
            .write(crate::StrOwner::into_raw(host));
        pair.add(1).write(word(i32::from(port)));
        Ok(pair)
    }
}

/// socket.gethostbyname: the IPv4 address of a host, as a dotted quad.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_gethostbyname(host: &Str) -> *const Str {
    let result = host_bytes(host, "gethostbyname")
        .and_then(|host| hostbyname(&host))
        .and_then(|ip| {
            crate::StrOwner::try_new(Str::from(ip.to_string()))
                .map(crate::StrOwner::into_raw)
                .map_err(|_| Error::memory_error())
        });
    finish(result, ptr::null())
}

/// socket.inet_aton(ip_string): the packed IPv4 address, accepting the C forms.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_inet_aton(text: &Str) -> *const Bytes {
    unsafe extern "C" {
        #[link_name = "inet_aton"]
        fn c_inet_aton(cp: *const libc::c_char, inp: *mut libc::in_addr) -> libc::c_int;
    }
    let result = (|| {
        let illegal = || Error::new(Kind::OSError, "illegal IP address string passed to inet_aton");
        let text = CString::new(text.as_bytes()).map_err(|_| {
            Error::new(Kind::ValueError, "embedded null character")
        })?;
        let mut addr = libc::in_addr { s_addr: 0 };
        // SAFETY: text is NUL-terminated and addr is a writable IPv4 address.
        if unsafe { c_inet_aton(text.as_ptr(), &mut addr) } == 0 {
            return Err(illegal());
        }
        crate::BytesOwner::try_new(addr.s_addr.to_ne_bytes().to_vec())
            .map(crate::BytesOwner::into_raw)
            .map_err(|_| Error::memory_error())
    })();
    finish(result, ptr::null())
}

/// socket.inet_ntoa(packed_ip): the dotted quad for four packed bytes.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_inet_ntoa(packed: &Bytes) -> *const Str {
    let result = (|| {
        let octets: [u8; 4] = packed.as_slice().try_into().map_err(|_| {
            Error::new(Kind::OSError, "packed IP wrong length for inet_ntoa")
        })?;
        crate::StrOwner::try_new(Str::from(Ipv4Addr::from(octets).to_string()))
            .map(crate::StrOwner::into_raw)
            .map_err(|_| Error::memory_error())
    })();
    finish(result, ptr::null())
}

/// A timeout in seconds, validated as socket.settimeout does.
fn timeout_seconds(seconds: f64) -> Result<Duration> {
    if seconds.is_nan() {
        return Err(Error::new(
            Kind::ValueError,
            "Invalid value NaN (not a number)",
        ));
    }
    if seconds < 0.0 {
        return Err(Error::new(Kind::ValueError, "Timeout value out of range"));
    }
    Duration::try_from_secs_f64(seconds).map_err(|_| {
        Error::new(
            Kind::OverflowError,
            "timestamp too large to convert to C PyTime_t",
        )
    })
}

fn timeout(seconds: f64, blocking: bool) -> Result<Option<Duration>> {
    if blocking {
        Ok(None)
    } else {
        timeout_seconds(seconds).map(Some)
    }
}

/// The timeout socket.setdefaulttimeout() installed for new sockets, in
/// nanoseconds; negative when there is none.
static DEFAULT_TIMEOUT_NS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

fn default_timeout() -> Option<Duration> {
    u64::try_from(DEFAULT_TIMEOUT_NS.load(std::sync::atomic::Ordering::Relaxed))
        .ok()
        .map(Duration::from_nanos)
}

/// Give a new socket the process default timeout, as socket.socket() does.
pub(super) fn apply_default_timeout(socket: &Object) -> Result<()> {
    match default_timeout() {
        Some(timeout) => set_timeout(socket, Some(timeout)),
        None => Ok(()),
    }
}

/// socket.setdefaulttimeout(value): `blocking` is true when the value is None.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_setdefaulttimeout(seconds: f64, blocking: bool) {
    let result = timeout(seconds, blocking).map(|timeout| {
        let nanos = timeout.map_or(-1, |timeout| {
            i64::try_from(timeout.as_nanos()).unwrap_or(i64::MAX)
        });
        DEFAULT_TIMEOUT_NS.store(nanos, std::sync::atomic::Ordering::Relaxed);
    });
    finish(result, ());
}

/// True when socket.getdefaulttimeout() is None.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_defaulttimeout_none() -> bool {
    default_timeout().is_none()
}

/// socket.getdefaulttimeout() in seconds when a default is installed.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_defaulttimeout() -> f64 {
    default_timeout().map_or(0.0, |timeout| timeout.as_secs_f64())
}

/// socket.settimeout(value): `blocking` is true when the value is None.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_sock_settimeout(s: &Object, seconds: f64, blocking: bool) {
    finish(
        timeout(seconds, blocking).and_then(|timeout| set_timeout(s, timeout)),
        (),
    );
}

/// True when socket.gettimeout() is None.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_sock_blocking(s: &Object) -> bool {
    get_timeout(s).is_none()
}

/// socket.gettimeout() in seconds for a socket with a timeout.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_sock_timeout(s: &Object) -> f64 {
    get_timeout(s).map_or(0.0, |timeout| timeout.as_secs_f64())
}

/// socket.recv_into(buffer, nbytes, flags) for a bytearray buffer.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_sock_recv_into(
    s: &Object,
    buffer: &Object,
    nbytes: usize,
    flags: usize,
) -> usize {
    let result = (|| {
        let flags = c_int(flags)?;
        // SAFETY: the caller roots the integer for this conversion.
        let requested = unsafe { Int::borrow(nbytes) }.to_i64().ok_or_else(|| {
            Error::new(
                Kind::OverflowError,
                "Python int too large to convert to C ssize_t",
            )
        })?;
        let requested = usize::try_from(requested)
            .map_err(|_| Error::new(Kind::ValueError, "negative buffersize in recv_into"))?;
        // SAFETY: the rooted bytearray is not entered again during this read.
        let capacity = unsafe {
            buffer.0.with(|storage| match storage {
                Storage::ByteArray(bytes) => bytes.len(),
                _ => unreachable!(),
            })
        };
        if requested > capacity {
            return Err(Error::new(
                Kind::ValueError,
                "buffer too small for requested bytes",
            ));
        }
        let size = if requested == 0 { capacity } else { requested };
        let data = recv(s, size, flags)?;
        // SAFETY: no other access to the bytearray is live; the prefix exists.
        unsafe {
            buffer.0.with_mut(|storage| match storage {
                Storage::ByteArray(bytes) => {
                    let count = data.len().min(bytes.len());
                    bytes[..count].copy_from_slice(&data[..count]);
                }
                _ => unreachable!(),
            });
        }
        Ok(Int::new(num_bigint::BigInt::from(data.len())).into_raw())
    })();
    finish(result, 1)
}

/// socket.makefile("rb"): a buffered reader that keeps the descriptor open.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_sock_makefile(s: &Object) -> *const Object {
    let result = (|| {
        if fd(s) < 0 {
            return Err(errno_error(io::Error::from_raw_os_error(libc::EBADF)));
        }
        let file = new_object(State::SocketFile(SocketFile::new(retain(s))))?;
        acquire_io_ref(s);
        Ok(file)
    })();
    finish(result, ptr::null())
}

/// Connect to the first address of `host` that accepts, as create_connection does.
fn connect_first(
    host: &[u8],
    port: i32,
    timeout: Option<Option<Duration>>,
    source: Option<*const usize>,
) -> Result<crate::ObjectOwner> {
    let service = port.to_string();
    let rows = getaddrinfo_raw(
        Some(host),
        Some(service.as_bytes()),
        libc::AF_UNSPEC,
        libc::SOCK_STREAM,
        0,
        0,
    )
    .map_err(ResolverFailure::into_error)?;
    let mut last = None;
    for info in rows {
        let attempt = (|| -> Result<crate::ObjectOwner> {
            let socket = open(info.addr.family(), info.ty, info.protocol)?;
            match timeout {
                Some(timeout) => set_timeout(&socket, timeout)?,
                None => apply_default_timeout(&socket)?,
            }
            if let Some(source) = source {
                // SAFETY: the caller keeps the exact (str, int) source tuple rooted.
                let local = unsafe { unpack_family(info.addr.family(), source, "bind") }?;
                bind(&socket, &local)?;
            }
            connect_address(&socket, &SocketAddress::Internet(info.addr))?;
            Ok(socket)
        })();
        match attempt {
            Ok(socket) => return Ok(socket),
            // Only a failed connection moves on to the next address. A
            // KeyboardInterrupt raised during an attempt ends the call.
            Err(error) if error.is_os_error() => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| Error::new(Kind::OSError, "getaddrinfo returns an empty list")))
}

/// socket.create_connection(address, timeout, source_address).
///
/// `timed` is false when the timeout argument was omitted; otherwise `blocking`
/// says the supplied value was None. `source` is null when no source address was given.
///
/// # Safety
/// `pair` and a non-null `source` are rooted exact (str, int) tuples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_net_create_connection(
    pair: *const usize,
    seconds: f64,
    blocking: bool,
    timed: bool,
    source: *const usize,
) -> *const Object {
    let result = (|| {
        // SAFETY: the call retains the exact address tuple.
        let (host, port) = unsafe { host_port(pair, "create_connection") }?;
        let timeout = if timed {
            Some(timeout(seconds, blocking)?)
        } else {
            None
        };
        connect_first(&host, port, timeout, (!source.is_null()).then_some(source))
    })();
    finish(result.map(crate::ObjectOwner::into_raw), ptr::null())
}

/// socket.getaddrinfo(host, port, family, type, proto, flags).
///
/// Rows are (family, type, proto, canonname, (host, port)) for both Internet
/// families; the family, type and protocol are plain integers.
///
/// # Safety
/// `row` describes (int, int, int, str, (str, int)) and `address` (str, int).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_net_getaddrinfo(
    host: &Str,
    port: usize,
    family: usize,
    ty: usize,
    proto: usize,
    flags: usize,
    row: *const RecordDescriptor,
    address: *const RecordDescriptor,
) -> *const Object {
    let result = (|| {
        let host = host_bytes(host, "getaddrinfo")?;
        let service = c_int(port)?.to_string();
        // An empty host is a name that does not resolve; only None means "no node".
        let rows = getaddrinfo_raw(
            Some(host.as_slice()),
            Some(service.as_bytes()),
            c_int(family)?,
            c_int(ty)?,
            c_int(proto)?,
            c_int(flags)?,
        )
        .map_err(ResolverFailure::into_error)?;
        let mut list = super::super::Words::new(6);
        for info in rows {
            list.values
                .try_reserve(1)
                .map_err(|_| Error::new(Kind::MemoryError, "sequence allocation failed"))?;
            let canonical = crate::StrOwner::try_new(Str::from(info.canonical))
                .map_err(|_| Error::memory_error())?;
            // SAFETY: the descriptors match these fields; every owner is transferred.
            let record = unsafe {
                let endpoint = internet_tuple(address, info.addr)?;
                let record = imre_record_new(row);
                record.write(word(info.addr.family()));
                record.add(1).write(word(info.ty));
                record.add(2).write(word(info.protocol));
                record
                    .add(3)
                    .write(crate::StrOwner::into_raw(canonical) as usize);
                record.add(4).write(endpoint as usize);
                record
            };
            list.values.push(record as usize);
        }
        Ok(list.into_object())
    })();
    finish(result.map(crate::ObjectOwner::into_raw), ptr::null())
}
