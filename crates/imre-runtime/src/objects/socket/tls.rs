//! TLS for compiled sockets.
//!
//! `wrap_socket` returns a new socket object that takes the connection from the
//! socket it was given, which is left detached as CPython leaves it. The new
//! object holds the TLS session for its whole life, so no operation on it can
//! reach the connection in cleartext while the session exists: a failed
//! handshake closes the connection and a failed unwrap() keeps the session.
//! The session borrows its socket instead of owning a reference, so a wrapped
//! socket that is dropped without close() still closes its descriptor.

use crate::Word;
use super::netstd::retain;
use super::*;
use crate::dynamic::native_tls::{NativeContext, NativeSession};
use crate::objects::netstd::{State, new_object};

fn with_context<T>(context: &Object, access: impl FnOnce(&mut NativeContext) -> T) -> T {
    // SAFETY: the compiler roots an exact context, and no closure reenters this cell.
    unsafe {
        context.0.with_mut(|storage| match storage {
            Storage::Net(state) => match &mut **state {
                State::TlsContext(context) => access(context),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        })
    }
}

/// Run a TLS operation with the session moved out of the socket: the provider
/// reads the socket's timeout and descriptor registration while it works.
///
/// None means the socket has no TLS state and the caller continues in cleartext.
/// While the session is out, another operation on the socket is an error, never
/// a cleartext fallback.
fn with_session<T>(
    s: &Object,
    access: impl FnOnce(&mut NativeSession) -> Result<T>,
) -> Option<Result<T>> {
    let taken = state(s, |s| match s.session.take() {
        Some(session) => {
            s.tls_busy = true;
            Ok(Some(session))
        }
        None if s.tls_busy => Err(Error::new(
            Kind::SslError,
            "another operation is using the TLS session of this socket",
        )),
        None => Ok(None),
    });
    let mut session = match taken {
        Ok(Some(session)) => session,
        Ok(None) => return None,
        Err(error) => return Some(Err(error)),
    };
    let result = access(&mut session);
    // A close() or shutdown() that ran meanwhile ended the TLS state: it stays ended.
    let ended = state(s, |s| {
        if std::mem::take(&mut s.tls_busy) {
            s.session = Some(session);
            None
        } else {
            Some(session)
        }
    });
    drop(ended);
    Some(result)
}

fn no_flags(flags: i32, method: &str) -> Result<()> {
    if flags == 0 {
        return Ok(());
    }
    Err(Error::new(
        Kind::ValueError,
        format!("non-zero flags not allowed in calls to {method}() on <class 'ssl.SSLSocket'>"),
    ))
}

/// Decrypted bytes for a wrapped socket; None for a cleartext socket.
pub(super) fn recv(s: &Object, size: usize, flags: i32) -> Option<Result<Vec<u8>>> {
    with_session(s, |session| {
        no_flags(flags, "recv")?;
        session.recv(size, super::super::stdlib::check_interrupt)
    })
}

pub(super) fn send(s: &Object, bytes: &[u8], flags: i32) -> Option<Result<usize>> {
    with_session(s, |session| {
        no_flags(flags, "send")?;
        session.send(bytes)
    })
}

pub(super) fn sendall(s: &Object, bytes: &[u8], flags: i32) -> Option<Result<()>> {
    with_session(s, |session| {
        no_flags(flags, "sendall")?;
        session.sendall(bytes, super::super::stdlib::check_interrupt)
    })
}

/// Drop the TLS state without a closing handshake, as close() and shutdown() do.
pub(super) fn discard(s: &Object) {
    drop(state(s, |s| {
        s.tls_busy = false;
        s.session.take()
    }));
}

fn session_required() -> Error {
    Error::new(Kind::ValueError, "No SSL wrapper around this socket")
}

/// Move the connection of `s` into a new socket object and leave `s` detached,
/// as SSLSocket's constructor does with the socket it is given.
fn take_connection(s: &Object) -> Result<crate::ObjectOwner> {
    let wrapped = uninitialized()?;
    let (family, kind, proto, raw, registration, timeout_ns) = state(s, |s| {
        (
            s.family,
            s.kind,
            s.proto,
            std::mem::replace(&mut s.fd, -1),
            s.tls.take(),
            s.timeout_ns,
        )
    });
    state(&wrapped, |wrapped| {
        wrapped.family = family;
        wrapped.kind = kind;
        wrapped.proto = proto;
        wrapped.fd = raw;
        wrapped.installation = 1;
        wrapped.tls = registration;
        wrapped.timeout_ns = timeout_ns;
        wrapped.tls_object = true;
    });
    Ok(wrapped)
}

fn int_arg(word: Word, what: &str) -> Result<i64> {
    // SAFETY: the caller roots the integer for this conversion.
    unsafe { Int::borrow(word) }.to_i64().ok_or_else(|| {
        Error::new(
            Kind::OverflowError,
            format!("{what} is too large to convert to a C integer"),
        )
    })
}

fn flags_arg(word: Word, what: &str) -> Result<u64> {
    u64::try_from(int_arg(word, what)?)
        .map_err(|_| Error::new(Kind::OverflowError, format!("{what} cannot be negative")))
}

fn int_word(value: u64) -> Word {
    Int::new(num_bigint::BigInt::from(value)).into_raw()
}

fn text_word(text: String) -> Result<*const Str> {
    crate::StrOwner::try_new(Str::from(text))
        .map(crate::StrOwner::into_raw)
        .map_err(|_| Error::memory_error())
}

fn new_context(context: Result<NativeContext>) -> *const Object {
    finish(
        context.and_then(|context| new_object(State::TlsContext(context))),
        ptr::null(),
    )
}

/// ssl.SSLContext(protocol).
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_context(protocol: Word) -> *const Object {
    new_context(c_int(protocol).and_then(NativeContext::new))
}

/// ssl.create_default_context(): a verifying client context with the system trust store.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_default_context() -> *const Object {
    new_context(NativeContext::default_client())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_get_verify_mode(context: &Object) -> Word {
    finish(
        with_context(context, |context| context.verify_mode()).map(|mode| int_word(mode as u64)),
        word(0),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_verify_mode(mode: Word, context: &Object) {
    finish(
        int_arg(mode, "verify_mode")
            .and_then(|mode| with_context(context, |context| context.set_verify_mode(mode))),
        (),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_get_check_hostname(context: &Object) -> bool {
    with_context(context, |context| context.check_hostname())
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_check_hostname(enabled: bool, context: &Object) {
    with_context(context, |context| context.set_check_hostname(enabled));
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_get_options(context: &Object) -> Word {
    int_word(with_context(context, |context| context.options()))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_options(options: Word, context: &Object) {
    finish(
        flags_arg(options, "options")
            .map(|options| with_context(context, |context| context.set_options(options))),
        (),
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_get_verify_flags(context: &Object) -> Word {
    int_word(with_context(context, |context| context.verify_flags()))
}

#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_verify_flags(flags: Word, context: &Object) {
    finish(
        flags_arg(flags, "verify_flags")
            .and_then(|flags| with_context(context, |context| context.set_verify_flags(flags))),
        (),
    );
}

/// SSLContext.load_default_certs() and set_default_verify_paths().
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_load_default_certs(context: &Object) {
    finish(
        with_context(context, |context| context.load_default_certs()),
        (),
    );
}

/// SSLContext.load_verify_locations(cafile).
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_load_verify_locations(context: &Object, cafile: &Str) {
    finish(
        with_context(context, |context| {
            context.load_verify_locations(cafile.as_str())
        }),
        (),
    );
}

/// SSLContext.set_ciphers(ciphers).
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_ciphers(context: &Object, ciphers: &Str) {
    finish(
        with_context(context, |context| context.set_ciphers(ciphers.as_str())),
        (),
    );
}

/// SSLContext.set_alpn_protocols(protocols) for an exact list[str].
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_set_alpn(context: &Object, protocols: &Object) {
    let result = (|| {
        // SAFETY: the rooted list is only read, and its strings are copied out.
        let names = unsafe {
            protocols.0.with(|storage| -> Result<Vec<String>> {
                let values = storage.sequence()?;
                values.check_kind(3);
                Ok(values
                    .values
                    .iter()
                    .map(|&word| (&*(word as *const Str)).as_str().to_owned())
                    .collect())
            })
        }?;
        with_context(context, |context| {
            context.set_alpn_protocols(names.iter().map(String::as_str))
        })
    })();
    finish(result, ());
}

/// SSLContext.wrap_socket(sock, server_hostname=...) for a connected client socket.
///
/// `named` is false when no server name was given. The result is a new socket
/// object that owns the connection; `s` is detached. When the session cannot be
/// set up or the handshake fails, the connection is closed before the error is
/// raised, so nothing can be sent on it in cleartext afterwards.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_wrap(
    context: &Object,
    s: &Object,
    host: &Str,
    named: bool,
    handshake: bool,
) -> *const Object {
    let result = (|| {
        if state(s, |s| s.session.is_some() || s.tls_busy) {
            return Err(Error::new(
                Kind::NotImplementedError,
                "the socket already has a TLS session",
            ));
        }
        if fd(s) < 0 {
            return Err(errno_error(io::Error::from_raw_os_error(libc::EBADF)));
        }
        with_context(context, |context| context.check_wrap(s, named))?;
        let wrapped = take_connection(s)?;
        let session = with_context(context, |context| {
            context.wrap(
                crate::ObjectOwner::clone(&wrapped),
                named.then(|| host.as_str()),
                handshake,
            )
        });
        match session {
            Ok(mut session) => {
                // SAFETY: from here the session lives in the socket it names, and leaves
                // it only for an operation whose caller holds that socket.
                unsafe { session.lend_to_socket() };
                state(&wrapped, |wrapped| wrapped.session = Some(Box::new(session)));
                Ok(wrapped)
            }
            Err(error) => {
                let _ = state(&wrapped, |wrapped| wrapped.close_fd());
                Err(error)
            }
        }
    })();
    finish(result.map(crate::ObjectOwner::into_raw), ptr::null())
}

/// SSLSocket.do_handshake().
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_do_handshake(s: &Object) {
    finish(
        with_session(s, |session| session.handshake()).unwrap_or_else(|| Err(session_required())),
        (),
    );
}

/// True when SSLSocket.version() has a protocol to report: False before the
/// handshake completes and after the TLS state ended.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_has_version(s: &Object) -> bool {
    let result = match with_session(s, |session| session.version()) {
        Some(version) => version.map(|version| version.is_some()),
        None if state(s, |s| s.tls_object) => Ok(false),
        None => Err(Error::new(
            Kind::AttributeError,
            "'socket' object has no attribute 'version'",
        )),
    };
    finish(result, false)
}

/// SSLSocket.version() after the handshake, e.g. "TLSv1.3".
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_version(s: &Object) -> *const Str {
    let result = with_session(s, |session| session.version())
        .unwrap_or_else(|| Err(session_required()))
        .and_then(|version| {
            version.ok_or_else(|| Error::new(Kind::ValueError, "the TLS handshake is incomplete"))
        })
        .and_then(text_word);
    finish(result, ptr::null())
}

/// True when the handshake selected an ALPN protocol.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_has_alpn(s: &Object) -> bool {
    with_session(s, |session| Ok(session.selected_alpn_protocol().is_some()))
        .and_then(Result::ok)
        .unwrap_or(false)
}

/// SSLSocket.selected_alpn_protocol() when one was selected.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_alpn(s: &Object) -> *const Str {
    let result = with_session(s, |session| Ok(session.selected_alpn_protocol()))
        .unwrap_or_else(|| Err(session_required()))
        .and_then(|protocol| text_word(protocol.unwrap_or_default()));
    finish(result, ptr::null())
}

/// SSLSocket.unwrap(): exchange close_notify and continue in cleartext on the
/// same socket, which is the result. When the exchange fails the session stays,
/// so later sends still go through TLS and fail there.
#[unsafe(no_mangle)]
pub extern "C" fn imre_net_tls_unwrap(s: &Object) -> *const Object {
    let result = with_session(s, |session| session.shutdown())
        .unwrap_or_else(|| Err(session_required()))
        .map(|()| {
            discard(s);
            retain(s)
        });
    finish(result.map(crate::ObjectOwner::into_raw), ptr::null())
}
