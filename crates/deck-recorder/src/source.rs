//! Where pictures and sound come from.
//!
//! The recorder opens nothing by itself. It asks a [`SourceProvider`] of the application, which
//! knows the capture, audio and Discord crates, and gets a channel of frames or chunks. The clock of
//! all of them is [`MediaClock`](deck_core::media::MediaClock).

use crate::error::SourceError;
use crate::scene::SourceSpec;
use deck_core::media::{
    AudioChunk, AudioRx, AudioTx, SourceId, VideoFrame, VideoRx, VideoTx, audio_channel,
    video_channel,
};
use std::any::Any;
use std::fmt;

/// Whatever keeps a source running. Dropping it ends the capture.
pub type SourceGuard = Box<dyn Any + Send>;

/// Says why a source ended, asked after its last item. `None` for an ordinary end.
pub type SourceEnd = Box<dyn FnOnce() -> Option<SourceError> + Send>;

/// An open source of pictures.
pub struct VideoStream {
    /// The frames. When every sender is gone the source has ended; it is opened again after a while
    /// if it is still wanted, so this is also what a source does that has a problem. It is not
    /// opened again if [`Self::end`] says that the permission is gone.
    pub frames: VideoRx,
    /// The size of the frames, if it is known before the first one.
    pub size: Option<(u32, u32)>,
    /// Why it ended.
    pub end: Option<SourceEnd>,
    /// Dropped when the source is no longer needed.
    pub guard: Option<SourceGuard>,
}

impl VideoStream {
    /// A stream of frames without anything to clean up.
    pub fn new(frames: VideoRx) -> Self {
        Self {
            frames,
            size: None,
            end: None,
            guard: None,
        }
    }

    /// Asks `end` why the source ended when it has.
    #[must_use]
    pub fn with_end(mut self, end: impl FnOnce() -> Option<SourceError> + Send + 'static) -> Self {
        self.end = Some(Box::new(end));
        self
    }

    /// Keeps `guard` until the source is no longer needed.
    #[must_use]
    pub fn with_guard(mut self, guard: impl Any + Send) -> Self {
        self.guard = Some(Box::new(guard));
        self
    }

    /// A single picture that stays.
    pub fn still(frame: VideoFrame) -> Self {
        let (tx, rx): (VideoTx, _) = video_channel();
        let size = Some((frame.width(), frame.height()));
        // There is room in a new channel.
        let _ = tx.try_send(frame);
        Self {
            frames: rx,
            size,
            end: None,
            guard: Some(Box::new(tx)),
        }
    }
}

impl fmt::Debug for VideoStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoStream")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// An open source of sound.
pub struct AudioStream {
    /// The chunks, in any format, which may change. A source may send nothing while it is silent.
    /// When every sender is gone the source has ended; see [`VideoStream::frames`].
    pub chunks: AudioRx,
    /// Why it ended.
    pub end: Option<SourceEnd>,
    /// Dropped when the source is no longer needed.
    pub guard: Option<SourceGuard>,
}

impl AudioStream {
    /// A stream of chunks without anything to clean up.
    pub fn new(chunks: AudioRx) -> Self {
        Self {
            chunks,
            end: None,
            guard: None,
        }
    }

    /// Asks `end` why the source ended when it has.
    #[must_use]
    pub fn with_end(mut self, end: impl FnOnce() -> Option<SourceError> + Send + 'static) -> Self {
        self.end = Some(Box::new(end));
        self
    }

    /// Keeps `guard` until the source is no longer needed.
    #[must_use]
    pub fn with_guard(mut self, guard: impl Any + Send) -> Self {
        self.guard = Some(Box::new(guard));
        self
    }

    /// A stream together with the sender that feeds it.
    pub fn channel() -> (AudioTx, Self) {
        let (tx, rx) = audio_channel();
        (tx, Self::new(rx))
    }
}

impl fmt::Debug for AudioStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioStream").finish_non_exhaustive()
    }
}

/// Opens sources for the recorder.
///
/// Calls come from worker threads, one per source, and may block. A source that is used in several
/// places is opened once.
///
/// Senders must never wait for the recorder: use `try_send` or a
/// [`lossy_channel`](deck_core::media::lossy_channel). A video source sends a frame when the picture
/// changes and may pause for as long as it likes in between.
pub trait SourceProvider: Send + Sync + 'static {
    /// Opens a source of pictures.
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError>;

    /// Opens a source of sound.
    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError>;
}

impl<P: SourceProvider + ?Sized> SourceProvider for std::sync::Arc<P> {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        (**self).open_video(spec)
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        (**self).open_audio(id)
    }
}

/// A provider with nothing to offer, for tests and for an application without capture.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSources;

impl SourceProvider for NoSources {
    fn open_video(&self, spec: &SourceSpec) -> Result<VideoStream, SourceError> {
        Err(SourceError::Unsupported(format!("{:?}", spec.kind())))
    }

    fn open_audio(&self, id: &SourceId) -> Result<AudioStream, SourceError> {
        Err(SourceError::NotFound(id.to_string()))
    }
}

/// Sends without ever waiting; says whether anybody still listens.
pub(crate) fn send_audio(tx: &AudioTx, chunk: AudioChunk) -> bool {
    !matches!(
        tx.try_send(chunk),
        Err(flume::TrySendError::Disconnected(_))
    )
}

/// Like [`send_audio`].
pub(crate) fn send_video(tx: &VideoTx, frame: VideoFrame) -> bool {
    !matches!(
        tx.try_send(frame),
        Err(flume::TrySendError::Disconnected(_))
    )
}
