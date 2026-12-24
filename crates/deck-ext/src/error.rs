//! What goes wrong with extensions.

use std::path::PathBuf;

use deck_core::fs::FsError;
use deck_core::paths::PathsError;

/// An error of the extension system.
#[derive(Debug, thiserror::Error)]
pub enum ExtError {
    /// The manifest is not one; the text names the field and what it expects.
    #[error("invalid manifest: {0}")]
    Manifest(#[from] ManifestError),
    /// A data file could not be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The data directories could not be made.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// A file operation on an extension's directory failed.
    #[error("{action} {}: {source}", path.display())]
    Io {
        /// What was tried, such as "cannot copy".
        action: &'static str,
        /// On which path.
        path: PathBuf,
        /// Why it failed.
        source: std::io::Error,
    },
    /// No extension has this id.
    #[error("there is no extension \"{0}\"")]
    NotFound(String),
    /// An extension with this id is installed already.
    #[error("the extension \"{0}\" is already installed")]
    AlreadyInstalled(String),
    /// The extension is part of the app.
    #[error("\"{0}\" is built into rizzy-deck and cannot be installed over or removed")]
    BuiltIn(String),
    /// The extension is installed but does not run.
    #[error("the extension \"{0}\" is not enabled")]
    NotEnabled(String),
    /// The extension has no such page, panel or command.
    #[error("the extension \"{extension}\" has no {kind} \"{id}\"")]
    NoSuchContribution {
        /// The extension.
        extension: String,
        /// "page", "panel", ...
        kind: &'static str,
        /// The id asked for.
        id: String,
    },
    /// The folder is too large to be an extension.
    #[error("{} holds more than an extension may: {limit}", path.display())]
    TooLarge {
        /// The folder.
        path: PathBuf,
        /// The limit it goes over.
        limit: String,
    },
    /// This build runs no extension code of the kind the entry is.
    #[error(
        "this build of rizzy-deck cannot run \"{entry}\": it was built without the `tsx` feature of deck-ext"
    )]
    NoRuntime {
        /// The manifest's entry.
        entry: String,
    },
    /// The TSX source does not compile. The text has a code frame.
    #[error("{file} does not compile:\n{message}")]
    Compile {
        /// The source file.
        file: String,
        /// The compiler's message.
        message: String,
    },
    /// The app shows no pages, notifications or links for extensions at the moment.
    #[error("nothing in the app takes requests of extensions now")]
    NobodyListens,
    /// The extension's background instance failed and is not started again yet.
    #[error("the extension \"{0}\" failed a moment ago; try again in a few seconds")]
    Resting(String),
    /// The extension asked for this too often.
    #[error("the extension \"{0}\" asks for this too often")]
    RateLimited(String),
    /// Too many events or commands wait already.
    #[error("extensions are too busy; try again")]
    Busy,
    /// A palette row wants something its extension may not do.
    #[error("the extension \"{extension}\" may not do this: {reason}")]
    Denied {
        /// The extension.
        extension: String,
        /// What is missing.
        reason: String,
    },
    /// A setting could not be read or written.
    #[error(transparent)]
    Setting(#[from] crate::settings::SettingError),
    /// The extension's engine could not be started.
    #[error("cannot start the extension \"{extension}\": {reason}")]
    Start {
        /// The extension.
        extension: String,
        /// Why.
        reason: String,
    },
}

impl ExtError {
    pub(crate) fn io(
        action: &'static str,
        path: impl Into<PathBuf>,
    ) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }
}

/// Why a manifest is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// The file is not JSON of the manifest's shape.
    #[error("{0}")]
    Json(String),
    /// The manifest is written for another version of the format.
    #[error(
        "manifest_version {found} is not supported (this rizzy-deck reads version {supported})"
    )]
    Version {
        /// The manifest's.
        found: u32,
        /// The one this build reads.
        supported: u32,
    },
    /// A field has a value it cannot have.
    #[error("{field}: {reason}")]
    Field {
        /// The path of the field, such as `commands[1].id`.
        field: String,
        /// What is wrong with it.
        reason: String,
    },
}

impl ManifestError {
    pub(crate) fn field(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Field {
            field: field.into(),
            reason: reason.into(),
        }
    }
}
