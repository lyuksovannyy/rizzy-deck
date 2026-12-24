//! What the recorder tells the application.

use crate::error::SourceError;
use crate::scene::SceneId;
use deck_core::bus::Bus;
use std::path::PathBuf;
use std::time::Duration;

pub(crate) type Events = Bus<RecorderEvent>;

/// What the recorder is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Nothing is recorded.
    #[default]
    Idle,
    /// Sources and encoders are being started.
    Starting,
    /// Recording.
    Recording,
    /// A recording is paused.
    Paused,
}

/// Instant replay.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplayState {
    /// Whether the buffer is running.
    pub active: bool,
    /// How much a replay saved now would hold.
    pub buffered: Duration,
    /// The size of the buffer in bytes.
    pub bytes: u64,
}

/// Everything a user interface shows about the recorder. Published twice a second while something
/// runs, and on every change.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RecorderState {
    /// What it is doing.
    pub phase: Phase,
    /// The length of the recording so far, without pauses.
    pub elapsed: Duration,
    /// The size of its files.
    pub bytes_written: u64,
    /// Frames missing in the recording because this computer was too slow.
    pub dropped_frames: u64,
    /// How fast the slowest encoder works: 1 keeps up, less means it falls behind.
    pub encoder_speed: Option<f32>,
    /// The encoder of the program, such as "NVENC H.264".
    pub encoder: Option<String>,
    /// The folder of the running recording.
    pub folder: Option<PathBuf>,
    /// The number of marks set.
    pub marks: usize,
    /// Recordings that have been stopped and are being completed.
    pub finishing: usize,
    /// Free bytes where recordings go.
    pub disk_free: Option<u64>,
    /// Instant replay.
    pub replay: ReplayState,
    /// The scene that is on.
    pub scene: Option<SceneId>,
    /// How long drawing the last program frame took, without encoding.
    pub render_time: Duration,
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq)]
pub enum RecorderEvent {
    /// The state changed or time has passed.
    State(Box<RecorderState>),
    /// Files are being written.
    Started {
        /// The folder they are in.
        folder: PathBuf,
    },
    /// A recording is complete.
    Finished {
        /// The folder it is in.
        folder: PathBuf,
        /// The program recording, if there is one.
        program: Option<PathBuf>,
    },
    /// A replay was saved.
    ReplaySaved {
        /// The folder it is in.
        folder: PathBuf,
        /// The program recording, if there is one.
        program: Option<PathBuf>,
    },
    /// A mark was set.
    Marked {
        /// Where in the recording.
        at: Duration,
        /// Its name.
        label: String,
    },
    /// The scene was switched.
    SceneChanged(SceneId),
    /// A source cannot be opened. It is tried again as long as it is in use.
    SourceFailed {
        /// The source in a few words.
        source: String,
        /// The reason.
        error: SourceError,
    },
    /// An encoder stopped working and was replaced.
    EncoderReplaced {
        /// What it was recording.
        track: String,
        /// The reason.
        reason: String,
    },
    /// There is little space left; the recording stops when it falls below the limit.
    LowDiskSpace {
        /// Free bytes.
        free: u64,
    },
    /// Something asked for did not work, or a recording is not complete.
    Failed {
        /// What was attempted.
        what: String,
        /// The reason.
        reason: String,
    },
}
