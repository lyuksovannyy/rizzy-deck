//! Errors.

use deck_core::fs::FsError;
use deck_core::media::MediaError;
use deck_core::platform::Platform;
use std::io;
use std::path::PathBuf;

/// Anything that can go wrong while recording.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    /// There is no ffmpeg on this computer, or not where the settings say.
    #[error("ffmpeg was not found. {hint}")]
    FfmpegMissing {
        /// How to install it on this operating system.
        hint: String,
    },
    /// The ffmpeg on this computer lacks something the recorder needs.
    #[error("ffmpeg {version} at {} is too old, 5.1 or newer is needed. {hint}", path.display())]
    FfmpegTooOld {
        /// Its version.
        version: String,
        /// Where it is.
        path: PathBuf,
        /// How to install a newer one on this operating system.
        hint: String,
    },
    /// ffmpeg ran and failed.
    #[error("{what} failed: {message}")]
    Ffmpeg {
        /// What it was doing.
        what: String,
        /// Its last words.
        message: String,
    },
    /// The ffmpeg on this computer was built without what reads this codec.
    #[error("this ffmpeg has no decoder for {0}")]
    NoDecoder(String),
    /// No encoder of the wanted kind works here.
    #[error("no working {codec} encoder: {reason}")]
    NoEncoder {
        /// The codec asked for.
        codec: String,
        /// What was tried, and what ffmpeg said to it.
        reason: String,
    },
    /// A file or process operation failed.
    #[error("{what}: {source}")]
    Io {
        /// What was attempted, including the path.
        what: String,
        /// The reason.
        source: io::Error,
    },
    /// A JSON file could not be loaded or saved.
    #[error(transparent)]
    File(#[from] FsError),
    /// A source sent impossible media.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// A source could not be opened.
    #[error(transparent)]
    Source(#[from] SourceError),
    /// Less space is left than the settings require.
    #[error("only {} MB are free in {}, at least {} MB are needed", free >> 20, path.display(), needed >> 20)]
    LowDiskSpace {
        /// The output folder.
        path: PathBuf,
        /// Bytes available.
        free: u64,
        /// Bytes required.
        needed: u64,
    },
    /// Neither the program nor any source is selected.
    #[error("nothing is selected to be recorded")]
    NothingToRecord,
    /// A recording is running already.
    #[error("a recording is already running")]
    AlreadyRecording,
    /// There is no recording to act on.
    #[error("no recording is running")]
    NotRecording,
    /// Instant replay is off.
    #[error("instant replay is off")]
    ReplayOff,
    /// The replay buffer holds nothing yet.
    #[error("the replay buffer is still empty")]
    ReplayEmpty,
    /// No scene has this id or name.
    #[error("there is no scene {0:?}")]
    UnknownScene(String),
    /// The scenes are not usable as they are.
    #[error("invalid scene: {0}")]
    InvalidScene(String),
    /// The file on disk can neither be read nor moved away, and saving would destroy it.
    #[error(
        "the old file cannot be read and could not be moved away, so it is not replaced; move it \
         yourself and restart Rizzy Deck"
    )]
    NotSaved,
    /// None of the files of a recording is there.
    #[error("the files of this recording were moved or deleted")]
    NothingToPlay,
    /// The folder belongs to another program, or to a newer version of this one.
    #[error("nothing can be changed in the folder of this recording; save it somewhere else")]
    NotKept,
    /// Its files are others now than those that were edited.
    #[error("the recording was replaced meanwhile; make the changes again")]
    Replaced,
    /// The trim leaves nothing, or everything is left out.
    #[error("nothing is left to be saved")]
    NothingToSave,
    /// The folder for a copy is that of the recording itself.
    #[error("choose a folder outside of the recording")]
    InsideRecording,
    /// The version was deleted.
    #[error("there is no version {0} any more")]
    UnknownVersion(u32),
    /// A file was written and is not what it should be. It was not used.
    #[error("{} was not written well: {problem}", file.display())]
    BadFile {
        /// The file.
        file: PathBuf,
        /// What is wrong with it.
        problem: String,
    },
    /// Not all of a file could be read, and what is missing would be lost with the original.
    #[error(
        "{} is damaged or was cut off ({problem}); the old files were kept, save it as a version instead",
        file.display()
    )]
    Damaged {
        /// The file.
        file: PathBuf,
        /// What ffmpeg said about it.
        problem: String,
    },
    /// The recorder has shut down.
    #[error("the recorder is not running")]
    Closed,
}

impl RecorderError {
    pub(crate) fn io(what: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let what = what.into();
        move |source| Self::Io { what, source }
    }

    /// Whether it is about a place this program may only read, so that trying again would not help.
    pub fn is_read_only(&self) -> bool {
        let Self::File(FsError::Write { source, .. }) = self else {
            return false;
        };
        let kind = source.kind();
        matches!(
            kind,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        )
    }

    /// The error for a missing ffmpeg, with what to do about it on this system.
    pub fn ffmpeg_missing() -> Self {
        Self::FfmpegMissing {
            hint: ffmpeg_install_hint(Platform::current()).to_owned(),
        }
    }
}

/// How to get ffmpeg.
pub const fn ffmpeg_install_hint(platform: Platform) -> &'static str {
    match platform {
        Platform::Linux => {
            "Install it with your package manager, for example `sudo pacman -S ffmpeg`, \
             `sudo apt install ffmpeg` or `sudo dnf install ffmpeg`."
        }
        Platform::Windows => {
            "Install it with `winget install Gyan.FFmpeg` and restart Rizzy Deck, or choose \
             ffmpeg.exe in the recorder settings."
        }
        Platform::MacOs => {
            "Install it with `brew install ffmpeg`, or choose the ffmpeg program in the recorder \
             settings."
        }
    }
}

/// Why a source could not be opened, or why it ended.
///
/// While the source is in use, opening is tried again after a time that grows from 1.5 to 10
/// seconds, but not after [`Denied`](Self::Denied) and [`Unsupported`](Self::Unsupported): these stay
/// until [`RecorderHandle::retry_source`](crate::RecorderHandle::retry_source) or `retry_audio` is
/// called, or until nobody uses the source any more and somebody starts to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// It does not exist now: an unplugged camera, a closed window, a user who left.
    #[error("{0} is not available")]
    NotFound(String),
    /// The user or the system refused, for example in the dialog of the Wayland screen-cast portal, now or
    /// before,
    /// or took the permission back, for example by stopping to share the screen.
    /// It is not tried again by itself, as that would show the dialog again and again. A provider gives this
    /// error without a dialog for what the user refused before, also when a source is opened from the start.
    #[error("{0}")]
    Denied(String),
    /// Nothing here can open this kind of source. It is not tried again by itself.
    #[error("{0} sources are not supported")]
    Unsupported(String),
    /// It exists and does not work.
    #[error("{0}")]
    Failed(String),
}

impl SourceError {
    /// Whether trying again could help without anybody doing something.
    pub(crate) const fn may_pass(&self) -> bool {
        matches!(self, Self::NotFound(_) | Self::Failed(_))
    }
}
