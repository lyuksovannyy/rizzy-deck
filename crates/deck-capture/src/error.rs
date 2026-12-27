//! What can go wrong, in terms the user interface can act on.

use crate::source::NotShared;
use crate::stream::Stage;
use deck_core::media::MediaError;
use deck_core::platform::PlatformError;
use std::path::PathBuf;
use std::time::Duration;

/// Why a source could not be listed or opened, or why a running stream ended.
///
/// The messages are written for users: they say what is missing and how to get it.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum CaptureError {
    /// This OS, or this build, has no way to do it.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The user or the OS denies access.
    #[error("no permission to capture {what}: {hint}")]
    PermissionDenied {
        /// What was to be captured.
        what: String,
        /// How to grant the permission.
        hint: String,
    },
    /// The user closed the system's source picker.
    #[error("the source picker was closed without choosing a source")]
    Cancelled,
    /// The desktop ended its question before the user chose something. Nobody can tell whether the user
    /// closed it in another way or the desktop did, so it counts as a no.
    #[error("the desktop closed its question before a source was chosen")]
    Dismissed,
    /// The desktop portal, or the interface needed from it, is not there.
    #[error("the desktop portal cannot capture: {reason}")]
    PortalMissing {
        /// What is missing and how to get it.
        reason: String,
    },
    /// No answer in time. For a portal source [`Stage::Picker`] means that the picker was open and
    /// the user did not choose.
    #[error("no answer within {} s, the source got as far as: {stage}", waited.as_secs_f32())]
    Timeout {
        /// How far it got.
        stage: Stage,
        /// How long it was waited for.
        waited: Duration,
    },
    /// The display, window, camera or file does not exist (any more).
    #[error("{0} was not found")]
    NotFound(String),
    /// Another program uses the device.
    #[error("{0} is in use by another program")]
    Busy(String),
    /// The source went away: the window was closed, the camera unplugged.
    #[error("the source has ended: {0}")]
    Ended(String),
    /// The user, or the desktop for them, took back the permission to capture this source while it
    /// ran. Never open it again until they ask for it; what was remembered of their choice is
    /// forgotten.
    #[error("sharing was stopped; choose it again to go on")]
    Stopped,
    /// The source offers no format this crate can read.
    #[error("{source_name} has no usable format: {detail}")]
    NoUsableFormat {
        /// The source.
        source_name: String,
        /// What it offers or answered.
        detail: String,
    },
    /// An external program is needed and not installed.
    #[error("{program} is needed and was not found: {hint}")]
    MissingProgram {
        /// The program.
        program: String,
        /// How to get it.
        hint: String,
    },
    /// ffmpeg ran and failed.
    #[error("ffmpeg could not capture: {0}")]
    Ffmpeg(String),
    /// An image file could not be read.
    #[error("cannot read the image {}: {reason}", path.display())]
    Image {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The picture that the desktop has made of the screen is of no use, and its file could not be deleted.
    #[error(
        "{reason}. Your desktop saved a picture of your screen as {}, and it could not be deleted. \
         Delete it if you do not want it",
        path.display()
    )]
    LeftBehind {
        /// The file.
        path: PathBuf,
        /// What is wrong with the picture.
        reason: String,
    },
    /// Options or a source description that make no sense.
    #[error("invalid capture settings: {0}")]
    Invalid(String),
    /// An OS interface failed in a way that fits none of the above.
    #[error("{context}: {message}")]
    Backend {
        /// What was attempted.
        context: String,
        /// What the OS said.
        message: String,
    },
    /// A frame of impossible dimensions.
    #[error(transparent)]
    Media(#[from] MediaError),
}

impl CaptureError {
    pub(crate) fn backend(context: impl Into<String>, error: impl std::fmt::Display) -> Self {
        Self::Backend {
            context: context.into(),
            message: error.to_string(),
        }
    }

    /// The answer of the user or of the system in this error. `None` for a fault, which may pass by itself.
    pub fn refusal(&self) -> Option<NotShared> {
        match self {
            Self::Cancelled => Some(NotShared::Declined),
            Self::Dismissed => Some(NotShared::Dismissed),
            // Some portals ask as soon as they get the kind of source, before they are told to start.
            Self::Timeout {
                stage: Stage::SessionCreated | Stage::SourcesSelected | Stage::Picker,
                ..
            } => Some(NotShared::Unanswered),
            Self::Stopped => Some(NotShared::Stopped),
            Self::PermissionDenied { .. } => Some(NotShared::NoPermission),
            _ => None,
        }
    }

    /// Whether another backend may succeed where this one failed. False when the user said no, or
    /// when the source itself is at fault.
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Unsupported(_)
                | Self::PortalMissing { .. }
                | Self::NoUsableFormat { .. }
                | Self::Backend { .. }
        )
    }
}
