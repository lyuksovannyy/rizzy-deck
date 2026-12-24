//! The operating system, and the error for things it does not provide.

use serde::{Deserialize, Serialize};
use std::fmt;

/// An operating system rizzy-deck supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// Linux, and any other Unix that is not macOS.
    Linux,
    /// Windows.
    Windows,
    /// macOS.
    MacOs,
}

impl Platform {
    /// The platform this binary was built for.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    /// The name shown to people: "Linux", "Windows" or "macOS".
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Something the operating system or this machine cannot do.
///
/// Feature crates wrap it with `#[error(transparent)] Platform(#[from] PlatformError)`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    /// The feature needs something that is missing here.
    #[error("{feature} is not available on this {os} system: {hint}")]
    Unsupported {
        /// What was asked for, starting a sentence, such as "Virtual camera".
        feature: String,
        /// The OS it was asked of.
        os: Platform,
        /// What is missing and how to get it, such as "load the v4l2loopback kernel module".
        hint: String,
    },
}

impl PlatformError {
    /// An [`Unsupported`](Self::Unsupported) error for the current platform.
    pub fn unsupported(feature: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::Unsupported {
            feature: feature.into(),
            os: Platform::current(),
            hint: hint.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_matches_the_build_target() {
        let expected = match std::env::consts::OS {
            "windows" => Platform::Windows,
            "macos" => Platform::MacOs,
            _ => Platform::Linux,
        };
        assert_eq!(Platform::current(), expected);
    }

    #[test]
    fn unsupported_names_the_feature_the_os_and_the_fix() {
        let error = PlatformError::Unsupported {
            feature: "Virtual camera".into(),
            os: Platform::MacOs,
            hint: "install the camera extension".into(),
        };
        assert_eq!(
            error.to_string(),
            "Virtual camera is not available on this macOS system: install the camera extension"
        );
        let PlatformError::Unsupported { os, .. } = PlatformError::unsupported("x", "y");
        assert_eq!(os, Platform::current());
    }
}
