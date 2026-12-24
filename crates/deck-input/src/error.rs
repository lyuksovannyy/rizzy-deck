use deck_core::{keys::Key, keys::MouseButton, platform::PlatformError};

/// What can go wrong when simulating input or looking at windows and displays.
#[derive(Debug, thiserror::Error)]
pub enum InputError {
    /// The OS, the desktop or the session has no way to do this.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),

    /// The OS has it, but this process may not use it. `fix` says exactly what to do.
    #[error("no permission for {what}. {fix}")]
    Permission {
        /// What was refused.
        what: String,
        /// The steps that grant it.
        fix: String,
    },

    /// The backend has no code for the key.
    #[error("{backend} cannot press the key {key}")]
    UnmappedKey {
        /// The backend that was asked.
        backend: &'static str,
        /// The key.
        key: Key,
    },

    /// The backend has no code for the mouse button.
    #[error("{backend} cannot press the mouse button {button}")]
    UnmappedButton {
        /// The backend that was asked.
        backend: &'static str,
        /// The button.
        button: MouseButton,
    },

    /// No display has this name.
    #[error("there is no display named \"{name}\" (found: {found})")]
    UnknownDisplay {
        /// The name that was asked for.
        name: String,
        /// The names there are, separated by commas.
        found: String,
    },

    /// The system reports no display at all.
    #[error("no display is connected")]
    NoDisplay,

    /// The text has a control character that no key types. Nothing was typed.
    #[error("the text contains a character that cannot be typed: U+{:04X}", *character as u32)]
    Untypeable {
        /// The character.
        character: char,
    },

    /// No enabled way of typing can type this text here.
    #[error("cannot type this text here: {}", tried.join("; "))]
    NoTextRoute {
        /// Every way that was considered and why it cannot be used.
        tried: Vec<String>,
    },

    /// A system call failed.
    #[error("{action}: {source}")]
    Os {
        /// What was being done.
        action: String,
        /// The error of the OS.
        source: std::io::Error,
    },

    /// A service (display server, compositor, D-Bus, portal) refused or answered nonsense.
    #[error("{service}: {message}")]
    Service {
        /// Who was asked.
        service: &'static str,
        /// What went wrong.
        message: String,
    },
}

impl InputError {
    #[allow(dead_code)] // Not every platform uses each constructor.
    pub(crate) fn os(action: impl Into<String>, source: impl Into<std::io::Error>) -> Self {
        Self::Os {
            action: action.into(),
            source: source.into(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn service(service: &'static str, error: impl std::fmt::Display) -> Self {
        Self::Service {
            service,
            message: error.to_string(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn unsupported(feature: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::Unsupported(PlatformError::unsupported(feature, hint))
    }
}

/// The result of everything in this crate.
pub type Result<T, E = InputError> = std::result::Result<T, E>;
