//! The TLS provider behind the compiled `ssl` module's entry points.
//!
//! Compiled programs have no Python heap: every failure becomes a native
//! error, and a handshake never runs a Python callback.

use std::ffi::CString;

use super::provider::{self, Failure, bio::BioFailure};
use crate::objects::errno_error;
use crate::objects::exceptions::{Error, Kind, Result};

/// An `ssl.SSLContext` of a compiled program.
pub(crate) struct NativeContext(provider::Context);

/// The TLS state of a compiled program's wrapped socket.
pub(crate) struct NativeSession(provider::Session);

fn failure(error: Failure) -> Error {
    let message = match error {
        Failure::UnsupportedProtocol(code) => {
            return Error::new(
                Kind::ValueError,
                format!("invalid or unsupported protocol version {code}"),
            );
        }
        Failure::Io(error) => return errno_error(error),
        Failure::Trust { message, .. }
        | Failure::Verify { message, .. }
        | Failure::Other(message) => message,
    };
    Error::new(Kind::OSError, message)
}

fn io_failure(error: BioFailure) -> Error {
    let message = match error {
        BioFailure::Tls(error) => return failure(error),
        BioFailure::ClientHello(_) => "unhandled TLS ClientHello",
        BioFailure::WantRead => "The operation did not complete (read)",
        BioFailure::WantWrite => "The operation did not complete (write)",
        BioFailure::ZeroReturn => "TLS/SSL connection has been closed (EOF)",
        BioFailure::Eof => "EOF occurred in violation of protocol",
        BioFailure::UnexpectedEof => "EOF occurred in violation of protocol",
        BioFailure::ProtocolIsShutdown => "The connection is shut down",
        BioFailure::ShutdownInInit => "The shutdown was requested during the handshake",
        BioFailure::ProtocolError { message, .. } => return Error::new(Kind::OSError, message),
    };
    Error::new(Kind::OSError, message)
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

    /// Attach a client TLS session to a connected socket and complete the handshake.
    pub(crate) fn wrap(
        &self,
        socket: crate::ObjectOwner,
        host: Option<&str>,
        handshake: bool,
    ) -> Result<NativeSession> {
        if self.0.check_hostname && host.is_none() {
            return Err(Error::new(
                Kind::ValueError,
                "check_hostname requires server_hostname",
            ));
        }
        crate::objects::socket::check_tls_mode(&socket)?;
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
    pub(crate) fn handshake(&mut self) -> Result<()> {
        self.0.handshake().map_err(io_failure)
    }

    pub(crate) fn send(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.0.send(bytes).map_err(io_failure)
    }

    pub(crate) fn sendall(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.sendall(bytes).map_err(io_failure)
    }

    /// Up to `size` decrypted bytes: empty at the peer's close, as a ragged EOF is.
    pub(crate) fn recv(&mut self, size: usize) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        data.try_reserve_exact(size)
            .map_err(|_| Error::memory_error())?;
        data.resize(size, 0);
        let until = crate::objects::socket::deadline(self.0.socket());
        let count = match self.0.read(&mut data, until) {
            Ok(count) => count,
            Err(BioFailure::ZeroReturn | BioFailure::Eof | BioFailure::UnexpectedEof) => 0,
            Err(error) => return Err(io_failure(error)),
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
