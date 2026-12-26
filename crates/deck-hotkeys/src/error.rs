//! The errors of this crate.

use deck_core::platform::PlatformError;
use deck_core::shortcut::{InvalidGlobalShortcut, Shortcut};

/// Why a shortcut could not be registered or recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    /// It would break ordinary typing or clicking.
    #[error(transparent)]
    Invalid(#[from] InvalidGlobalShortcut),
    /// Another binding of this manager has the same shortcut.
    #[error("{shortcut} is already used by {id:?}")]
    AlreadyUsed {
        /// The shortcut both want.
        shortcut: Shortcut,
        /// The binding that has it.
        id: String,
    },
    /// An empty id.
    #[error("a shortcut needs an id")]
    EmptyId,
    /// Esc was pressed, or [`cancel_capture`](crate::HotkeyManager::cancel_capture) was called.
    #[error("recording the shortcut was cancelled")]
    Cancelled,
    /// Nothing usable was pressed in time.
    #[error("no key was pressed in time")]
    TimedOut,
    /// Two recordings at once.
    #[error("a shortcut is already being recorded")]
    CaptureBusy,
    /// The user has to allow something first.
    #[error("{problem}. {fix}")]
    Permission {
        /// What is not allowed, without a final period.
        problem: String,
        /// How to allow it, as whole sentences.
        fix: String,
    },
    /// Only the desktop can register shortcuts here, and it has no way to express this one.
    #[error(
        "{} do not work as global shortcuts here: only the desktop can register them, and it takes \
         keys only", if .shortcut.mouse().is_some() { "Mouse buttons" } else { "Modifier keys alone" }
    )]
    KeysOnly {
        /// A mouse button, or a modifier key on its own.
        shortcut: Shortcut,
    },
    /// This system cannot do it at all.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The operating system or desktop refused.
    #[error("{0}")]
    System(String),
    /// The manager is being dropped.
    #[error("the shortcut manager is shut down")]
    Closed,
}
