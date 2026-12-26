use deck_core::fs::FsError;
use deck_core::platform::PlatformError;

/// What can go wrong with the clipboard or its history.
///
/// No text of these errors quotes what was copied, so they may be logged and shown.
#[derive(Debug, thiserror::Error)]
pub enum ClipboardError {
    /// The clipboard cannot be watched here; the message says what is missing.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// A call to the operating system failed.
    #[error("{what} failed: {source}")]
    Os {
        /// What was tried.
        what: &'static str,
        /// What the system said.
        source: std::io::Error,
    },
    /// The display server or the owner of the clipboard failed to answer.
    #[error("the clipboard failed: {0}")]
    Service(String),
    /// The desktop did not put on the clipboard what it was given.
    #[error("the desktop did not take it, so the clipboard has something else")]
    NotTaken,
    /// The clipboard is empty.
    #[error("the clipboard is empty")]
    Empty,
    /// What is on the clipboard may not be kept.
    #[error("what is on the clipboard cannot be kept: {0}")]
    NotKept(Skipped),
    /// The history was closed, or the backend was.
    #[error("the clipboard history has stopped")]
    Stopped,
    /// The entry was removed meanwhile.
    #[error("the entry is no longer in the history")]
    NoSuchEntry,
    /// The tab was removed meanwhile.
    #[error("the tab no longer exists")]
    NoSuchTab,
    /// The default history cannot be renamed or removed.
    #[error("the default history cannot be renamed or removed")]
    DefaultTab,
    /// A tab needs a name that no other has.
    #[error("{0}")]
    TabName(&'static str),
    /// The entry has no text, or too few of the entries have.
    #[error("{0}")]
    NoText(&'static str),
    /// A file of the history is missing or cannot be read.
    #[error("the content of this entry is gone: {0}")]
    Content(std::io::Error),
    /// A file cannot be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The history was written by a newer version of the application, and was left as it is.
    #[error("the clipboard history was saved by a newer version (format {0}); it was not changed")]
    Newer(u32),
    /// The file to import is not an export of the clipboard history.
    #[error("{0}")]
    Import(String),
    /// A transformation does not fit the text.
    #[error("{0}")]
    Transform(String),
}

/// Why something that was copied was not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skipped {
    /// The application marked it as a secret.
    Sensitive,
    /// It came from an application on the list of ignored ones.
    IgnoredApp,
    /// It is larger than the limit for its kind.
    TooLarge,
    /// Its kind is not kept.
    Kind,
    /// Recording is paused.
    Paused,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Sensitive => "the application marked it as a secret",
            Self::IgnoredApp => "its application is on the list of ignored ones",
            Self::TooLarge => "it is larger than the limit",
            Self::Kind => "its kind is not kept",
            Self::Paused => "recording is paused",
        })
    }
}

impl ClipboardError {
    #[allow(dead_code, reason = "not every backend needs it")]
    pub(crate) fn os(what: &'static str, source: impl Into<std::io::Error>) -> Self {
        let source = source.into();
        Self::Os { what, source }
    }

    #[allow(dead_code, reason = "not every backend needs it")]
    pub(crate) fn service(error: impl std::fmt::Display) -> Self {
        Self::Service(error.to_string())
    }
}

/// The result of this crate's operations.
pub type Result<T, E = ClipboardError> = std::result::Result<T, E>;
