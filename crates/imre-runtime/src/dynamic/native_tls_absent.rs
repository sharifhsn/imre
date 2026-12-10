//! The compiled `ssl` entry points on targets without the TLS provider
//! (no Unix sockets, so no `_ssl` module). Creating a context raises, so no
//! context or session ever exists and the remaining methods are unreachable.

use crate::objects::exceptions::{Error, Kind, Result};

/// Uninhabited: no context can be created on this target.
pub(crate) enum NativeContext {}

/// Uninhabited: sessions come only from a context.
pub(crate) enum NativeSession {}

fn unavailable() -> Error {
    Error::new(Kind::ModuleNotFoundError, "No module named '_ssl'")
}

impl NativeContext {
    pub(crate) fn new(_protocol: i32) -> Result<Self> {
        Err(unavailable())
    }

    pub(crate) fn default_client() -> Result<Self> {
        Err(unavailable())
    }

    pub(crate) fn verify_mode(&self) -> Result<i64> {
        match *self {}
    }

    pub(crate) fn set_verify_mode(&mut self, _mode: i64) -> Result<()> {
        match *self {}
    }

    pub(crate) fn check_hostname(&self) -> bool {
        match *self {}
    }

    pub(crate) fn set_check_hostname(&mut self, _enabled: bool) {
        match *self {}
    }

    pub(crate) fn options(&self) -> u64 {
        match *self {}
    }

    pub(crate) fn set_options(&mut self, _options: u64) {
        match *self {}
    }

    pub(crate) fn verify_flags(&self) -> u64 {
        match *self {}
    }

    pub(crate) fn set_verify_flags(&mut self, _flags: u64) -> Result<()> {
        match *self {}
    }

    pub(crate) fn load_default_certs(&mut self) -> Result<()> {
        match *self {}
    }

    pub(crate) fn load_verify_locations(&mut self, _cafile: &str) -> Result<()> {
        match *self {}
    }

    pub(crate) fn set_alpn_protocols<'a>(
        &mut self,
        _protocols: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        match *self {}
    }

    pub(crate) fn set_ciphers(&mut self, _ciphers: &str) -> Result<()> {
        match *self {}
    }

    pub(crate) fn check_wrap(&self, _socket: &crate::objects::Object, _named: bool) -> Result<()> {
        match *self {}
    }

    pub(crate) fn wrap(
        &self,
        _socket: crate::ObjectOwner,
        _host: Option<&str>,
        _handshake: bool,
    ) -> Result<NativeSession> {
        match *self {}
    }
}

impl NativeSession {
    /// # Safety
    /// As for the provider's session: never callable here.
    pub(crate) unsafe fn lend_to_socket(&mut self) {
        match *self {}
    }

    pub(crate) fn handshake(&mut self) -> Result<()> {
        match *self {}
    }

    pub(crate) fn send(&mut self, _bytes: &[u8]) -> Result<usize> {
        match *self {}
    }

    pub(crate) fn sendall(
        &mut self,
        _bytes: &[u8],
        _check_signals: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        match *self {}
    }

    pub(crate) fn recv(
        &mut self,
        _size: usize,
        _check_signals: impl FnMut() -> Result<()>,
    ) -> Result<Vec<u8>> {
        match *self {}
    }

    pub(crate) fn version(&self) -> Result<Option<String>> {
        match *self {}
    }

    pub(crate) fn selected_alpn_protocol(&self) -> Option<String> {
        match *self {}
    }

    pub(crate) fn shutdown(&mut self) -> Result<()> {
        match *self {}
    }
}
