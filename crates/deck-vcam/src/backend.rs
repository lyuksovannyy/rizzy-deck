//! What every way of being a camera has in common.

use crate::{OutputFormat, VcamConfig, VcamError};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// The ways to appear as a camera to other programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    /// Linux: a device of the v4l2loopback kernel module.
    V4l2Loopback,
    /// Linux: a video source in the PipeWire graph.
    PipeWire,
    /// Windows 11: a camera of the Media Foundation virtual camera API.
    MediaFoundation,
    /// Windows and macOS: the virtual camera that OBS Studio installed.
    ObsCamera,
}

impl BackendKind {
    /// The name for people.
    pub const fn title(self) -> &'static str {
        match self {
            Self::V4l2Loopback => "v4l2loopback",
            Self::PipeWire => "PipeWire",
            Self::MediaFoundation => "Media Foundation virtual camera",
            Self::ObsCamera => "OBS Virtual Camera",
        }
    }

    /// Which programs find the camera when this backend provides it.
    pub const fn consumers(self) -> &'static str {
        match self {
            Self::V4l2Loopback => {
                "every program that reads /dev/video*: Discord, Chromium and Electron programs, \
                 Firefox, Zoom, OBS, ffmpeg. Flatpak programs need access to devices. Version 0.15 \
                 of the module serves one program at a time."
            }
            Self::PipeWire => {
                "programs that take cameras from PipeWire or the desktop's camera portal: OBS, \
                 GNOME Camera, GStreamer, Firefox with media.webrtc.camera.allow-pipewire, \
                 Chromium with its PipeWire camera flag. Discord and Zoom do not see it."
            }
            Self::MediaFoundation => {
                "every program that uses the Windows camera stack, through Media Foundation, \
                 DirectShow or WinRT."
            }
            Self::ObsCamera if cfg!(windows) => {
                "programs that support DirectShow cameras: Discord, browsers, Zoom, Teams. The \
                 Windows Camera app does not see it."
            }
            Self::ObsCamera => "every program that uses the macOS camera stack.",
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.title())
    }
}

/// Which backend [`VirtualCamera::open`](crate::VirtualCamera::open) uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendPreference {
    /// The first one that works, in the order of [`list_backends`].
    #[default]
    Auto,
    /// This one or an error.
    Only(BackendKind),
}

/// What [`list_backends`] found out about a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendInfo {
    /// Which one.
    pub kind: BackendKind,
    /// Whether it can be opened now.
    pub availability: Availability,
    /// The cameras it could use, for backends that need an existing one.
    pub devices: Vec<CameraDevice>,
}

/// Whether a backend can be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Yes, unless someone else is faster.
    Available,
    /// No.
    Unavailable {
        /// What is missing.
        reason: String,
        /// How to get it, if there is a way.
        setup: Option<Setup>,
    },
}

impl Availability {
    /// Whether it is [`Self::Available`].
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    pub(crate) fn from_error(error: VcamError) -> Self {
        match error {
            VcamError::Unavailable { reason, setup, .. } => Self::Unavailable {
                reason,
                setup: setup.map(|setup| *setup),
            },
            other => Self::Unavailable {
                reason: other.to_string(),
                setup: None,
            },
        }
    }
}

/// An existing camera device that frames can be written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    /// The name other programs show.
    pub name: String,
    /// Where it is, for [`VcamConfig::device`](crate::VcamConfig::device).
    pub path: PathBuf,
    /// Whether nobody feeds it yet. `None` when that cannot be told without opening it.
    pub free: Option<bool>,
    /// v4l2loopback: whether it hides its output side while it is fed. Chromium and what is built
    /// on it (Discord) ignore devices that do not.
    pub exclusive_caps: Option<bool>,
}

/// What the user has to do, as text to show and commands to copy. Nothing here is ever run by this
/// crate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Setup {
    /// One sentence that says what the steps are for.
    pub summary: String,
    /// Commands for a terminal, in order. They ask for the administrator's password themselves.
    pub commands: Vec<String>,
    /// Files to write as administrator, so that it stays this way after a restart.
    pub files: Vec<SetupFile>,
}

/// A file of a [`Setup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupFile {
    /// Where.
    pub path: PathBuf,
    /// What, with the final line break.
    pub contents: String,
}

impl fmt::Display for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary)?;
        for command in &self.commands {
            write!(f, "\n    {command}")?;
        }
        for file in &self.files {
            write!(f, "\n  {}:", file.path.display())?;
            for line in file.contents.lines() {
                write!(f, "\n    {line}")?;
            }
        }
        Ok(())
    }
}

/// What a camera has settled on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Negotiated {
    /// The pixel format.
    pub format: OutputFormat,
    /// Width in pixels, even.
    pub width: u32,
    /// Height in pixels, even.
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
}

/// An open camera. Lives on the worker thread, where it was also made.
pub(crate) trait Output {
    fn kind(&self) -> BackendKind;

    /// The name programs show, and where the camera is.
    fn device(&self) -> CameraDevice;

    /// What to write next. May change between frames.
    fn negotiated(&self) -> Negotiated;

    /// How many programs read from the camera now, or `None` if this cannot be told.
    fn consumers(&mut self) -> Result<Option<u32>, VcamError>;

    /// Shows a frame that has the negotiated format and size, without padding. An error means that
    /// the camera is gone.
    fn write(&mut self, data: &[u8]) -> Result<(), VcamError>;
}

/// Looks at every backend of this OS, in the order [`BackendPreference::Auto`] tries them.
///
/// Cheap enough for a settings page, but it reads files and may load a library, so not for every
/// frame of a UI.
pub fn list_backends() -> Vec<BackendInfo> {
    crate::platform::list()
}

pub(crate) fn open(config: &VcamConfig) -> Result<Box<dyn Output>, VcamError> {
    let kinds = match config.backend {
        BackendPreference::Only(kind) => return crate::platform::open(kind, config),
        BackendPreference::Auto => crate::platform::ORDER,
    };
    let mut first = None;
    for kind in kinds {
        match crate::platform::open(*kind, config) {
            Ok(output) => return Ok(output),
            Err(error) => {
                log::info!("{kind} cannot be used: {error}");
                // The first backend is the best one, so how to get it is the best advice.
                first.get_or_insert(error);
            }
        }
    }
    Err(first.unwrap_or_else(|| no_backend().into()))
}

pub(crate) fn no_backend() -> deck_core::platform::PlatformError {
    deck_core::platform::PlatformError::unsupported(
        "a virtual camera",
        "rizzy-deck can provide one on Linux, Windows and macOS",
    )
}

/// The error for asking for a backend of another OS.
pub(crate) fn wrong_os(kind: BackendKind) -> VcamError {
    let hint = match kind {
        BackendKind::V4l2Loopback | BackendKind::PipeWire => "it exists on Linux only",
        BackendKind::MediaFoundation => "it exists on Windows 11 only",
        BackendKind::ObsCamera => "on Linux, OBS uses v4l2loopback, which is supported directly",
    };
    deck_core::platform::PlatformError::unsupported(kind.title(), hint).into()
}
