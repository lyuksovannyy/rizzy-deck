//! Paths as text where they are Unicode, and as what the system has otherwise.

use serde::{Deserialize, Serialize};
#[cfg(any(unix, windows))]
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

/// The path of a file on its way to another process or into a file. It never shows in a log.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PathParts", into = "PathParts")]
pub struct AnyPath(pub PathBuf);

impl fmt::Debug for AnyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AnyPath(..)")
    }
}

/// What a path consists of on this system.
#[cfg(unix)]
type Part = u8;
#[cfg(not(unix))]
type Part = u16;

/// A path as it is written.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PathParts {
    Text(String),
    /// Bytes on Unix, and units of UTF-16 on Windows.
    Parts(Vec<Part>),
}

impl From<AnyPath> for PathParts {
    fn from(AnyPath(path): AnyPath) -> Self {
        match path.into_os_string().into_string() {
            Ok(text) => Self::Text(text),
            #[cfg(unix)]
            Err(name) => {
                use std::os::unix::ffi::OsStringExt as _;
                Self::Parts(name.into_vec())
            }
            #[cfg(windows)]
            Err(name) => {
                use std::os::windows::ffi::OsStrExt as _;
                Self::Parts(name.encode_wide().collect())
            }
            #[cfg(not(any(unix, windows)))]
            Err(name) => Self::Text(name.to_string_lossy().into_owned()),
        }
    }
}

impl From<PathParts> for AnyPath {
    fn from(path: PathParts) -> Self {
        Self(match path {
            PathParts::Text(text) => text.into(),
            #[cfg(unix)]
            PathParts::Parts(bytes) => {
                use std::os::unix::ffi::OsStringExt as _;
                OsString::from_vec(bytes).into()
            }
            #[cfg(windows)]
            PathParts::Parts(units) => {
                use std::os::windows::ffi::OsStringExt as _;
                OsString::from_wide(&units).into()
            }
            #[cfg(not(any(unix, windows)))]
            PathParts::Parts(units) => String::from_utf16_lossy(&units).into(),
        })
    }
}
