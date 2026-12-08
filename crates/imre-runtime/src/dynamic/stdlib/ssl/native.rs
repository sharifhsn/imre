//! The TLS provider behind the compiled `ssl` module's entry points.
//!
//! Compiled programs have no Python heap: every failure becomes a native
//! error, and a handshake never runs a Python callback.

use std::ffi::CString;

use super::provider::{self, Failure, bio::BioFailure};
use crate::objects::errno_error;
use crate::objects::exceptions::{Error, Kind, Result};

/// One SSL_read returns at most one record's plaintext (2^14 bytes), so a
/// larger buffer is never filled.
const MAX_PLAINTEXT_READ: usize = 16 * 1024;

/// An `ssl.SSLContext` of a compiled program.
pub(crate) struct NativeContext(provider::Context);

/// The TLS state of a compiled program's wrapped socket.
pub(crate) struct NativeSession(provider::Session);

/// The ssl exception classes follow CPython: ssl.SSLError for a protocol or
/// configuration failure, its subclasses for the conditions callers test for,
/// and the ordinary OSError subclasses for failures of the connection itself.
fn failure(error: Failure) -> Error {
    match error {
        Failure::UnsupportedProtocol(code) => Error::new(
            Kind::ValueError,
            format!("invalid or unsupported protocol version {code}"),
        ),
        Failure::Io(error) => errno_error(error),
        Failure::Verify { message, .. } => Error::new(
            Kind::SslCertVerificationError,
            format!("[SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed: {message}"),
        ),
        Failure::Trust { message, .. } | Failure::Other(message) => {
            Error::new(Kind::SslError, message)
        }
    }
}

fn io_failure(error: BioFailure) -> Error {
    let (kind, message) = match error {
        BioFailure::Tls(error) => return failure(error),
        BioFailure::ClientHello(_) => {
            return Error::new(Kind::RuntimeError, "unhandled TLS ClientHello");
        }
        BioFailure::WantRead => (
            Kind::SslWantReadError,
            "The operation did not complete (read)",
        ),
        BioFailure::WantWrite => (
            Kind::SslWantWriteError,
            "The operation did not complete (write)",
        ),
        BioFailure::ZeroReturn => (
            Kind::SslZeroReturnError,
            "TLS/SSL connection has been closed (EOF)",
        ),
        BioFailure::Eof => (Kind::SslEofError, "EOF occurred in violation of protocol"),
        BioFailure::UnexpectedEof => (
            Kind::SslEofError,
            "[SSL: UNEXPECTED_EOF_WHILE_READING] EOF occurred in violation of protocol",
        ),
        BioFailure::ProtocolIsShutdown => (
            Kind::SslError,
            "[SSL: PROTOCOL_IS_SHUTDOWN] protocol is shutdown",
        ),
        BioFailure::ShutdownInInit => (
            Kind::SslError,
            "[SSL: SHUTDOWN_WHILE_IN_INIT] shutdown while in init",
        ),
        BioFailure::ProtocolError { reason, message } => {
            let message = match reason {
                Some(reason) => format!("[SSL: {reason}] {message}"),
                None => format!("[SSL] {message}"),
            };
            return Error::new(Kind::SslError, message);
        }
    };
    Error::new(kind, message)
}

fn c_text(text: &str) -> Result<CString> {
    CString::new(text).map_err(|_| Error::new(Kind::ValueError, "embedded null character"))
}

impl NativeContext {
    /// `ssl.SSLContext(protocol)`.
    pub(crate) fn new(protocol: i32) -> Result<Self> {
        let method = provider::Method::lookup(protocol).map_err(failure)?;
        provider::Context::new(method).map(Self).map_err(failure)
    }

    /// `ssl.create_default_context()` for server authentication.
    pub(crate) fn default_client() -> Result<Self> {
        let mut context = Self::new(16)?;
        context.load_default_certs()?;
        context.0.apply_default_verify_flags().map_err(failure)?;
        Ok(context)
    }

    pub(crate) fn verify_mode(&self) -> Result<i64> {
        self.0.verify_mode().map_err(failure)
    }

    pub(crate) fn set_verify_mode(&mut self, mode: i64) -> Result<()> {
        let mode = i32::try_from(mode)
            .map_err(|_| Error::new(Kind::ValueError, "invalid value for verify_mode"))?;
        self.0
            .set_verify_mode(mode)
            .map_err(|message| Error::new(Kind::ValueError, message))
    }

    pub(crate) fn check_hostname(&self) -> bool {
        self.0.check_hostname
    }

    pub(crate) fn set_check_hostname(&mut self, enabled: bool) {
        self.0.set_check_hostname(enabled);
    }

    pub(crate) fn options(&self) -> u64 {
        self.0.options()
    }

    pub(crate) fn set_options(&mut self, options: u64) {
        let old = self.0.options();
        self.0.change_options(old & !options, options & !old);
    }

    pub(crate) fn verify_flags(&self) -> u64 {
        u64::from(self.0.verify_flags())
    }

    pub(crate) fn set_verify_flags(&mut self, flags: u64) -> Result<()> {
        self.0.set_verify_flags(flags as _).map_err(failure)
    }

    pub(crate) fn load_default_certs(&mut self) -> Result<()> {
        self.0.set_default_verify_paths().map_err(failure)
    }

    pub(crate) fn load_verify_locations(&mut self, cafile: &str) -> Result<()> {
        let cafile = c_text(cafile)?;
        self.0
            .load_verify_locations(Some(cafile.as_c_str()), None, None)
            .map_err(failure)
    }

    /// The protocols in preference order, sent in the ALPN wire format.
    pub(crate) fn set_alpn_protocols<'a>(
        &mut self,
        protocols: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let mut wire = Vec::new();
        for protocol in protocols {
            let length = u8::try_from(protocol.len())
                .ok()
                .filter(|length| *length != 0)
                .ok_or_else(|| {
                    Error::new(
                        Kind::OSError,
                        "ALPN protocols must be 1 to 255 bytes long",
                    )
                })?;
            wire.push(length);
            wire.extend_from_slice(protocol.as_bytes());
        }
        self.0.set_alpn_protocols(&wire).map_err(failure)
    }

    pub(crate) fn set_ciphers(&mut self, ciphers: &str) -> Result<()> {
        let ciphers = c_text(ciphers)?;
        self.0.set_ciphers(&ciphers).map_err(failure)
    }

    /// The checks wrap_socket makes before it takes the connection from its socket.
    pub(crate) fn check_wrap(&self, socket: &crate::objects::Object, named: bool) -> Result<()> {
        if self.0.check_hostname && !named {
            return Err(Error::new(
                Kind::ValueError,
                "check_hostname requires server_hostname",
            ));
        }
        crate::objects::socket::check_tls_mode(socket)
    }

    /// Attach a client TLS session to a connected socket and complete the handshake.
    ///
    /// The session holds a reference to the socket until `lend_to_socket`.
    pub(crate) fn wrap(
        &self,
        socket: crate::ObjectOwner,
        host: Option<&str>,
        handshake: bool,
    ) -> Result<NativeSession> {
        let mut session = NativeSession(
            provider::Session::wrap(&self.0, socket, host, false).map_err(io_failure)?,
        );
        if handshake {
            session.handshake()?;
        }
        Ok(session)
    }
}

impl NativeSession {
    /// Release the session's reference to its socket before the socket stores it.
    ///
    /// # Safety
    /// From this call on, the session must be dropped no later than its socket:
    /// it lives in that socket, or in an operation whose caller holds the socket.
    pub(crate) unsafe fn lend_to_socket(&mut self) {
        // SAFETY: the caller's contract is the endpoint's.
        unsafe { self.0.endpoint.borrow_socket() };
    }

    pub(crate) fn handshake(&mut self) -> Result<()> {
        self.0.handshake().map_err(io_failure)
    }

    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.0.send(bytes).map_err(io_failure)
    }

    /// Send everything, one TLS record at a time, with a pending-signal check
    /// between records.
    pub(crate) fn sendall(
        &mut self,
        bytes: &[u8],
        mut check_signals: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for record in bytes.chunks(16 * 1024) {
            self.0.sendall(record).map_err(io_failure)?;
            check_signals()?;
        }
        Ok(())
    }

    /// Up to `size` decrypted bytes: empty at the peer's close, as a ragged EOF is.
    ///
    /// A signal that interrupts the wait runs `check_signals`; unless that
    /// raises, the read continues against the original deadline (PEP 475).
    pub(crate) fn recv(
        &mut self,
        size: usize,
        mut check_signals: impl FnMut() -> Result<()>,
    ) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        let size = size.min(MAX_PLAINTEXT_READ);
        data.try_reserve_exact(size)
            .map_err(|_| Error::memory_error())?;
        data.resize(size, 0);
        let until = crate::objects::socket::deadline(self.0.socket());
        let count = loop {
            match self.0.read(&mut data, until) {
                Ok(count) => break count,
                Err(BioFailure::ZeroReturn | BioFailure::Eof | BioFailure::UnexpectedEof) => {
                    break 0;
                }
                Err(BioFailure::Tls(Failure::Io(error)))
                    if error.kind() == std::io::ErrorKind::Interrupted =>
                {
                    check_signals()?;
                }
                Err(error) => return Err(io_failure(error)),
            }
        };
        data.truncate(count);
        Ok(data)
    }

    /// `SSLSocket.version()`: None before the handshake completes.
    pub(crate) fn version(&self) -> Result<Option<String>> {
        let ssl = self.0.retain_ssl().map_err(failure)?;
        Ok(ssl
            .negotiated_version()
            .map(|version| version.to_string_lossy().into_owned()))
    }

    pub(crate) fn selected_alpn_protocol(&self) -> Option<String> {
        self.0
            .selected_alpn_protocol()
            .map(|protocol| String::from_utf8_lossy(&protocol).into_owned())
    }

    /// Send close_notify and return the socket to cleartext, as `unwrap()` does.
    pub(crate) fn shutdown(&mut self) -> Result<()> {
        self.0.shutdown().map_err(io_failure)
    }
}
