//! Where the plugin listens.

use std::{io, path::PathBuf};

/// Overrides the address, for both sides. For tests and unusual setups.
pub const ENDPOINT_ENV: &str = "RIZZY_DECK_SUNBIRD_ENDPOINT";

/// The address of the control channel: a socket path on Unix, a pipe name (`\\.\pipe\...`) on
/// Windows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Endpoint(PathBuf);

impl Endpoint {
    /// At this address.
    pub fn new(address: impl Into<PathBuf>) -> Self {
        Self(address.into())
    }

    /// The address both sides use unless told otherwise.
    ///
    /// On Linux `$XDG_RUNTIME_DIR/rizzy-deck/sunbird.sock`, or the same below `/run/user/<uid>` or
    /// `/tmp/rizzy-deck-<uid>` without that variable. On macOS below the user's own temporary
    /// folder. On Windows a pipe named after the user.
    pub fn resolve() -> io::Result<Self> {
        if let Some(address) = std::env::var_os(ENDPOINT_ENV).filter(|a| !a.is_empty()) {
            return Ok(Self(address.into()));
        }
        crate::sys::default_endpoint().map(Self)
    }

    /// The address itself.
    pub fn address(&self) -> &std::path::Path {
        &self.0
    }
}
