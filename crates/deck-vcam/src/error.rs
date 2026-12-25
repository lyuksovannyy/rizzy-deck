use crate::{BackendKind, Setup};
use deck_core::media::MediaError;
use deck_core::platform::PlatformError;
use std::fmt;
use std::io;

/// Why a camera could not be opened or fed.
#[derive(Debug, thiserror::Error)]
pub enum VcamError {
    /// This OS, or this version of it, has no such camera.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The backend lacks something that can be installed, loaded or freed.
    #[error("{backend} is not available: {reason}{}", Hint(.setup))]
    Unavailable {
        /// Which one.
        backend: BackendKind,
        /// What is missing.
        reason: String,
        /// How to get it, if there is a way.
        setup: Option<Box<Setup>>,
    },
    /// The size or rate asked for is impossible.
    #[error("{0}")]
    BadConfig(String),
    /// The OS refused something.
    #[error("{action}: {source}")]
    Io {
        /// What was attempted.
        action: String,
        /// The answer.
        source: io::Error,
    },
    /// A media service or library refused something.
    #[error("{action}: {reason}")]
    Backend {
        /// What was attempted.
        action: String,
        /// The answer.
        reason: String,
    },
    /// The frame cannot be converted.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// The camera stopped earlier, for example because its device disappeared.
    #[error("the virtual camera has stopped")]
    Closed,
    /// A bug in this crate.
    #[error("internal error: {0}")]
    Internal(&'static str),
}

impl VcamError {
    pub(crate) fn io(action: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            action: action.into(),
            source,
        }
    }

    #[cfg_attr(
        not(any(target_os = "linux", target_os = "macos", windows)),
        expect(dead_code)
    )]
    pub(crate) fn backend(action: impl Into<String>, reason: impl fmt::Display) -> Self {
        Self::Backend {
            action: action.into(),
            reason: reason.to_string(),
        }
    }

    /// How to make it work, when there is a way.
    pub fn setup(&self) -> Option<&Setup> {
        match self {
            Self::Unavailable { setup, .. } => setup.as_deref(),
            _ => None,
        }
    }
}

struct Hint<'a>(&'a Option<Box<Setup>>);

impl fmt::Display for Hint<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(setup) => write!(f, "\n{setup}"),
            None => Ok(()),
        }
    }
}
