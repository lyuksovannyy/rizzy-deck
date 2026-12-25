use crate::config::ChannelId;
use crate::device::DeviceId;
use deck_core::fs::FsError;
use deck_core::platform::PlatformError;

/// What can go wrong with devices, streams and the mixer.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The device is not plugged in, or the id is of another audio host.
    #[error("the audio device {0} is not available")]
    DeviceNotFound(DeviceId),
    /// The system refused access, usually to the microphone.
    #[error("access to the audio device was denied: {hint}")]
    PermissionDenied {
        /// How to grant the access.
        hint: String,
    },
    /// The system has asked the user for access. Opening the device again tells the answer.
    #[error("waiting for you to allow Rizzy Deck to {what}")]
    PermissionPending {
        /// What the user was asked for, such as "use the microphone".
        what: &'static str,
    },
    /// No audio server or subsystem answers.
    #[error("no audio system is available: {0}")]
    HostUnavailable(String),
    /// The device offers no format this crate can use, or refused the requested one.
    #[error("unsupported audio format: {0}")]
    UnsupportedFormat(String),
    /// Another program has the device for itself.
    #[error("the audio device is in use by another program")]
    DeviceBusy,
    /// The audio system did not answer in time.
    #[error("the audio system did not answer in time while {0}")]
    Timeout(&'static str),
    /// Any other failure the audio system reported.
    #[error("the audio system reported an error: {0}")]
    Backend(String),
    /// There is no such channel in the mixer.
    #[error("the mixer has no channel {0}")]
    UnknownChannel(ChannelId),
    /// The channel exists already.
    #[error("the mixer already has a channel {0}")]
    DuplicateChannel(ChannelId),
    /// The channel's source is not [`SourceConfig::Push`](crate::SourceConfig::Push).
    #[error("channel {0} does not take pushed audio")]
    NotAPushChannel(ChannelId),
    /// A fixed limit of the real-time side is reached.
    #[error("the mixer cannot hold more than {limit} {what}")]
    LimitReached {
        /// What there are too many of.
        what: &'static str,
        /// How many fit.
        limit: usize,
    },
    /// A parameter is not a number, or an engine setting is out of range.
    #[error("invalid value: {0}")]
    InvalidValue(String),
    /// The mix thread has not taken commands for a while.
    #[error("the audio engine is not responding")]
    EngineBusy,
    /// The engine this handle belongs to has been shut down.
    #[error("the audio engine has stopped")]
    EngineStopped,
    /// A worker thread could not be started.
    #[error("cannot start an audio thread: {0}")]
    Thread(#[from] std::io::Error),
    /// The mixer file could not be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The operating system cannot do this.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
}
