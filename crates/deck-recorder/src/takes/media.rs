//! Reading the files of a recording: what a player asks, whoever answers it.
//! [`FfmpegMedia`](super::FfmpegMedia) does it with ffmpeg.
//!
//! All times are times of the take. In a recording these are the timestamps in its files; in a file of somebody else
//! the take begins at its [`origin`](super::Part::origin).

use crate::error::RecorderError;
use crate::pacing::FrameRate;
use crate::scene::CanvasSize;
use deck_core::media::VideoFrame;
use parking_lot::Mutex;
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
    /// Its first timestamp: that of its first picture, or of its first sound if it has no video.
    pub start: Duration,
    /// The timestamp at its end, if known. A file that was cut off may not say.
    pub end: Option<Duration>,
    /// What went wrong while the end was looked for, so that there may be more after it.
    pub damage: Option<String>,
    /// What it says about itself.
    pub about: About,
}

/// What a file says about itself, for the user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct About {
    /// Its title.
    pub title: Option<String>,
    /// Who made it.
    pub artist: Option<String>,
    /// What it is a part of.
    pub album: Option<String>,
    /// Its sounds, in order.
    pub sounds: Vec<AboutSound>,
    /// Whether its colors are brighter than a usual screen shows them.
    pub is_hdr: bool,
    /// Whether it has a picture that belongs to its sound, such as the cover of an album.
    pub has_cover: bool,
    /// Whether it has subtitles.
    pub has_subtitles: bool,
    /// Whether it has chapters.
    pub has_chapters: bool,
    /// Whether it has no list of its key frames, so that nobody can go to an exact place in it.
    pub is_rough: bool,
    /// Whether it is a GIF: pictures without a sound, each with a time of its own.
    pub is_gif: bool,
    /// Whether something of it is transparent, which is white in a film.
    pub is_see_through: bool,
}

/// What a file says about one of its sounds.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AboutSound {
    /// Its title, such as "Commentary".
    pub title: Option<String>,
    /// The three letters of its language, such as "eng".
    pub language: Option<String>,
    /// Whether it is the one to play if the user has not chosen another.
    pub is_default: bool,
}

/// Which pictures to read.
#[derive(Debug, Clone, PartialEq)]
pub struct PictureAsk {
    /// The file.
    pub file: PathBuf,
    /// [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
    /// [`Part::origin`](super::Part::origin).
    pub origin: Duration,
    /// The time of the first picture that is wanted: a multiple of the time between two pictures.
    pub at: Duration,
    /// How many there are per second, whatever the file has.
    pub rate: FrameRate,
    /// The size to scale the whole picture to, whatever its shape. The caller keeps the shape.
    pub size: CanvasSize,
    /// Decode on the graphics card, if there is one that can. The first picture takes longer then (0.2 s in
    /// a test), and all others need half as much of the processor.
    pub use_hardware: bool,
}

/// Which small pictures to read, for dragging and for previews.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyAsk {
    /// The file.
    pub file: PathBuf,
    /// [`Part::file_start`](super::Part::file_start).
    pub file_start: Duration,
    /// [`Part::origin`](super::Part::origin).
    pub origin: Duration,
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
    /// [`Part::origin`](super::Part::origin).
    pub origin: Duration,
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

/// Gives up reading from another thread, whatever that has open at the moment. Clones share it, and once it is
/// set it stays so.
#[derive(Debug, Clone, Default)]
pub struct Halt(Arc<Mutex<Halted>>);

#[derive(Debug, Default)]
struct Halted {
    is_set: bool,
    /// What is open.
    open: Vec<Stopper>,
}

impl Halt {
    /// How many files are read for one of these at the same time, at most.
    pub(super) const AT_ONCE: usize = 4;

    /// Ends all that is read, and all that would be.
    pub fn set(&self) {
        let mut state = self.0.lock();
        state.is_set = true;
        for stopper in state.open.drain(..) {
            stopper.stop();
        }
    }

    /// Whether it was given up.
    pub fn is_set(&self) -> bool {
        self.0.lock().is_set
    }

    /// This was opened just now. It is ended at once if nobody wants it any more.
    pub fn watch(&self, stopper: Stopper) {
        let mut state = self.0.lock();
        if state.is_set {
            stopper.stop();
        } else {
            if state.open.len() == Self::AT_ONCE {
                // Ended long ago.
                state.open.remove(0);
            }
            state.open.push(stopper);
        }
    }
}

/// Pictures, one after the other. When it is dropped, the file is closed.
pub trait PictureStream: Send {
    /// The next one; blocks until it is there. `None` at the end of the file. The first one is always there:
    /// it is the last picture of the file for a time behind its end. One whose memory is that of the picture
    /// before is the same picture.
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
    /// What is in a file. An answer is remembered as long as the file does not change. That can take a minute
    /// for a file that was cut off; `halt` ends it, with [`RecorderError::Closed`].
    fn probe(&self, file: &Path, halt: &Halt) -> Result<Probe, RecorderError>;

    /// Opens a video at any time.
    fn pictures(&self, ask: &PictureAsk) -> Result<Box<dyn PictureStream>, RecorderError>;

    /// Opens a video for a few small pictures over all its length, each the last key frame before its
    /// time. That is much faster than decoding everything.
    fn key_pictures(&self, ask: &KeyAsk) -> Result<Box<dyn PictureStream>, RecorderError>;

    /// Opens sounds at any time.
    fn sounds(&self, ask: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError>;
}
