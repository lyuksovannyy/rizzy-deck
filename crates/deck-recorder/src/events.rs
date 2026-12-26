//! What the recorder tells the application.

use crate::error::SourceError;
use crate::manifest::{TrackKind, TrackSource};
use crate::pacing::FrameRate;
use crate::rates::{FrameReport, Shortfall};
use crate::scene::{CanvasSize, SceneId};
use crate::setup::RecorderMode;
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

/// How one of the files of a recording is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackHealth {
    /// It waits for its source, which has sent nothing yet. The file will be black or silent up to
    /// the moment it does, and there is none if it never does.
    #[default]
    Waiting,
    /// Its source works and is being recorded.
    Recording,
    /// Its source has ended or failed. The file goes on, black or silent, in case it comes back.
    Interrupted,
    /// It cannot be recorded any more. The others go on.
    Failed,
}

/// One of the files of a running recording.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackState {
    /// The id it will have in the manifest: the path of the file without its extension.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it is; `None` for the program and the mix of all voices.
    pub kind: Option<TrackKind>,
    /// What it records, as in the manifest; `None` for the program and the mix of all voices.
    pub source: Option<TrackSource>,
    /// How it is doing.
    pub health: TrackHealth,
    /// Why it waits, was interrupted or failed, if that is known.
    pub problem: Option<String>,
    /// The size of its pictures, once known.
    pub size: Option<CanvasSize>,
    /// For how long there was something of its source, which can be less than the recording is long. The
    /// rest of its file is black or silent.
    pub recorded: Duration,
    /// What encodes its pictures, such as "NVENC H.264".
    pub encoder: Option<String>,
    /// The size of its files so far.
    pub bytes: u64,
    /// Its frames; `None` for sound.
    pub frames: Option<FrameReport>,
}

/// Everything a user interface shows about the recorder. Published twice a second while something
/// runs, and on every change.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RecorderState {
    /// What it is doing.
    pub phase: Phase,
    /// Whether the recording has nothing yet: it waits for somebody in a call, or in split mode for
    /// something that its rules are about.
    pub waits_for_call: bool,
    /// How the running recording records. The setup can say something else already, for the next one.
    pub mode: RecorderMode,
    /// Its files, the program first.
    pub tracks: Vec<TrackState>,
    /// The frames of the program, or in split mode of the file that is doing worst. `None` while
    /// nothing with pictures is recorded.
    pub frames: Option<FrameReport>,
    /// The length of the recording so far, without pauses.
    pub elapsed: Duration,
    /// The size of its files.
    pub bytes_written: u64,
    /// Frames missing in the recording because this computer was too slow or an encoder failed.
    pub dropped_frames: u64,
    /// The part of the pictures of the last four seconds that the slowest encoder took in time: 1
    /// keeps up, less means that it falls behind or that frames are dropped. Absent for the first
    /// second. Pauses do not count.
    pub encoder_speed: Option<f32>,
    /// The encoder of the program, such as "NVENC H.264".
    pub encoder: Option<String>,
    /// The folder of the running recording.
    pub folder: Option<PathBuf>,
    /// The number of marks set.
    pub marks: usize,
    /// Recordings that have been stopped and are being completed.
    pub finishing: usize,
    /// The folders these are in. Nobody may delete them yet.
    pub finishing_folders: Vec<PathBuf>,
    /// The size and frame rate of the running recording of the program. A scene with others is
    /// fitted into it until the recording ends.
    pub format: Option<(CanvasSize, FrameRate)>,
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
        /// Files the program goes on in, if its encoder had to be replaced.
        more_files: Vec<PathBuf>,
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
    /// The active scene has another size or frame rate than the running recording, which keeps its
    /// own until it ends. Until then the scene is drawn into the old size.
    FormatDeferred {
        /// The size of the scene.
        size: CanvasSize,
        /// Its frame rate.
        fps: FrameRate,
    },
    /// A source that delivered something has ended, such as a closed window or an unplugged camera.
    /// It is shown black, or is silent, and is opened again as soon as it is back.
    SourceEnded {
        /// The source in a few words.
        source: String,
        /// Why, if that is known.
        reason: Option<String>,
    },
    /// A source cannot be opened, or the permission for it was taken back while it ran. It is tried again as long as it is in use, except after
    /// [`SourceError::Denied`] and [`SourceError::Unsupported`].
    SourceFailed {
        /// The source in a few words.
        source: String,
        /// The reason.
        error: SourceError,
    },
    /// An encoder stopped working and was replaced. A recording goes on in another file, and what
    /// the encoder had not written yet is lost.
    EncoderReplaced {
        /// What it was recording: the file without its extension.
        track: String,
        /// The reason.
        reason: String,
        /// The name of the file it goes on in. Absent for instant replay.
        file: Option<String>,
        /// What encodes the pictures now, such as "NVENC H.264". Absent for sound.
        encoder: Option<String>,
    },
    /// A recording has lost frames for some seconds, as something is too slow. Sent once for each track
    /// and reason. [`RecorderState::frames`] has the numbers as they go on.
    RateMissed {
        /// The name of the track.
        track: String,
        /// What is too slow; never [`Shortfall::Source`], which loses nothing.
        reason: Shortfall,
        /// The frames per second that get into the file.
        measured: f64,
        /// Those that were asked for.
        wanted: f64,
    },
    /// The graphics card cannot encode more videos at the same time, so this track is encoded by the
    /// processor, which takes a good part of its time.
    HardwareFull {
        /// The name of the track.
        track: String,
        /// The encoder there is no more room for, such as "NVENC H.264".
        full: String,
        /// The one that is used, such as "Software H.264".
        instead: String,
    },
    /// The replay buffer took too much memory and holds less from now on than the settings say.
    ReplayShortened {
        /// Its new length.
        length: Duration,
        /// What it took.
        bytes: u64,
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
