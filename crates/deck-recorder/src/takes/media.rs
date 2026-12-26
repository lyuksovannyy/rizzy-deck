//! Reading the files of a recording: the one place that knows how ffmpeg is asked.
//!
//! All times are times of the take, which are the timestamps in its files.
//!
//! To be written (package 2): [`FfmpegMedia`]. The signatures are final.

use crate::error::RecorderError;
use crate::ffmpeg::Ffmpeg;
use crate::pacing::FrameRate;
use crate::scene::CanvasSize;
use deck_core::media::VideoFrame;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The pictures of a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureInfo {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// Pictures per second, if known.
    pub fps: Option<FrameRate>,
}

/// What is in a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Probe {
    /// Its video, if it has one.
    pub picture: Option<PictureInfo>,
    /// How many audio streams it has.
    pub sounds: usize,
    /// Its end as a time of the take, if known. A file that was cut off may not say.
    pub end: Option<Duration>,
}

/// Which pictures to read.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureAsk {
    /// The file.
    pub file: PathBuf,
    /// [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
    /// The time of the first picture that is wanted.
    pub at: Duration,
    /// How many there are per second, whatever the file has.
    pub rate: FrameRate,
    /// The size to scale the whole picture to, whatever its shape. The caller keeps the shape.
    pub size: CanvasSize,
}

/// Which small pictures to read, for dragging and for previews.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyAsk {
    /// The file.
    pub file: PathBuf,
    /// [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
    /// The time between two pictures.
    pub every: Duration,
    /// The size to scale to.
    pub size: CanvasSize,
}

/// One of the sounds to read.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundInput {
    /// The file.
    pub file: PathBuf,
    /// Which of its audio streams, from zero.
    pub stream: usize,
    /// [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
}

/// Which sounds to read, all from the same time on.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundAsk {
    /// The time of the first sample.
    pub at: Duration,
    /// From one to [`MAX_SOUNDS`](super::MAX_SOUNDS).
    pub sounds: Vec<SoundInput>,
}

/// Ends a stream from another thread, also while that waits for media.
#[derive(Clone)]
pub struct Stopper(Arc<dyn Fn() + Send + Sync>);

impl Stopper {
    /// One that does this. It may be called more than once.
    pub fn new(stop: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(stop))
    }

    /// Ends the stream. Whoever waits for it gets its end or an error soon, and no more media.
    pub fn stop(&self) {
        (self.0)();
    }
}

impl fmt::Debug for Stopper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Stopper")
    }
}

/// Pictures, one after the other. When it is dropped, the file is closed.
pub trait PictureStream: Send {
    /// The next one; blocks until it is there. `None` at the end of the file.
    ///
    /// [`VideoFrame::pts`] is its time in the take: for [`Media::pictures`] the `n`th is at
    /// `at + n / rate`, and for [`Media::key_pictures`] at `n * every`. At a time before the file begins
    /// it is black; where the file has no new picture, the last one comes again.
    ///
    /// The format is NV12 or BGRA.
    fn next(&mut self) -> Result<Option<VideoFrame>, RecorderError>;

    /// Ends it from another thread.
    fn stopper(&self) -> Stopper;
}

/// Sounds next to each other. When it is dropped, the files are closed.
pub trait SoundStream: Send {
    /// Fills `out`, whose length is a multiple of twice the number of sounds; blocks until that much is
    /// there. The samples are at 48 kHz: left and right of the first sound, left and right of the second
    /// and so on, then the next moment. A sound is silent before its file begins and after it ends, so
    /// this goes on for ever.
    fn read(&mut self, out: &mut [f32]) -> Result<(), RecorderError>;

    /// Ends it from another thread.
    fn stopper(&self) -> Stopper;
}

/// Reads files. Everything blocks, so none of it is for the main thread.
pub trait Media: Send + Sync {
    /// What is in a file. An answer is remembered as long as the file does not change.
    fn probe(&self, file: &Path) -> Result<Probe, RecorderError>;

    /// Opens a video at any time.
    fn pictures(&self, ask: &PictureAsk) -> Result<Box<dyn PictureStream>, RecorderError>;

    /// Opens a video for a few small pictures over all its length, each the last key frame before its
    /// time. That is much faster than decoding everything.
    fn key_pictures(&self, ask: &KeyAsk) -> Result<Box<dyn PictureStream>, RecorderError>;

    /// Opens sounds at any time.
    fn sounds(&self, ask: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError>;
}

/// Reads files with ffmpeg, one process per stream.
///
/// To be written by package 2.
#[derive(Debug, Clone)]
pub struct FfmpegMedia {
    ffmpeg: Ffmpeg,
}

impl FfmpegMedia {
    /// With this program.
    pub fn new(ffmpeg: Ffmpeg) -> Self {
        Self { ffmpeg }
    }

    /// The program.
    pub fn ffmpeg(&self) -> &Ffmpeg {
        &self.ffmpeg
    }
}

const PLAYING: RecorderError = RecorderError::NotYet("playing a recording");

impl Media for FfmpegMedia {
    fn probe(&self, _: &Path) -> Result<Probe, RecorderError> {
        Err(PLAYING)
    }

    fn pictures(&self, _: &PictureAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        Err(PLAYING)
    }

    fn key_pictures(&self, _: &KeyAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        Err(PLAYING)
    }

    fn sounds(&self, _: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError> {
        Err(PLAYING)
    }
}
