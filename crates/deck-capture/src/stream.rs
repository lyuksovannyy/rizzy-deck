//! The handle of a running source, and the worker behind it.
//!
//! Every source runs on a thread of its own that ends with the [`CaptureStream`]. Backends fill
//! pictures through a [`Sink`], which converts, scales, paces and hands them over; none of them
//! deals with channels.

use crate::convert::{self, Crop, RawImage, Scaler};
use crate::error::CaptureError;
use crate::source::{CaptureOptions, Size};
use deck_core::media::{LossySender, MediaClock, PixelFormat, VideoFrame, VideoRx, lossy_channel};
use parking_lot::Mutex;
use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How far a source has got. Later stages compare greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// Opening has begun.
    Starting,
    /// The desktop portal answered.
    PortalConnected,
    /// The portal made a session.
    SessionCreated,
    /// The portal accepted the kind of source and the options.
    SourcesSelected,
    /// The portal was asked to start and shows its picker, unless it remembers the choice.
    Picker,
    /// The user has allowed a source.
    Granted,
    /// The PipeWire connection for the source is open.
    RemoteOpened,
    /// The device or stream is open; no picture yet.
    Connected,
    /// Picture size and layout are agreed on.
    Negotiated,
    /// Pictures arrive.
    Streaming,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Starting => "starting",
            Self::PortalConnected => "connected to the desktop portal",
            Self::SessionCreated => "portal session created",
            Self::SourcesSelected => "portal accepted the source options",
            Self::Picker => "source picker open, waiting for the user",
            Self::Granted => "source granted by the user",
            Self::RemoteOpened => "PipeWire remote opened",
            Self::Connected => "connected to the source, no format yet",
            Self::Negotiated => "picture format negotiated, no picture yet",
            Self::Streaming => "streaming",
        })
    }
}

/// The implementation behind a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Backend {
    /// XDG desktop portal and PipeWire.
    Portal,
    /// Polling the X server.
    X11,
    /// Video4Linux2.
    V4l2,
    /// Windows.Graphics.Capture.
    WindowsGraphicsCapture,
    /// Media Foundation.
    MediaFoundation,
    /// ScreenCaptureKit.
    ScreenCaptureKit,
    /// AVFoundation.
    AvFoundation,
    /// An ffmpeg child process.
    Ffmpeg,
    /// Made by this crate.
    Generator,
}

/// What is known about a running stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    /// The implementation.
    pub backend: Backend,
    /// How far it has got.
    pub stage: Stage,
    /// The size of the frames delivered, once known. Changes when a window is resized.
    pub size: Option<Size>,
    /// The size of the source before scaling.
    pub source_size: Option<Size>,
    /// What the backend delivers, for a details view, e.g. `MJPEG 1920x1080 30 fps`.
    pub format: String,
    /// Frames made.
    pub frames: u64,
    /// Frames replaced by newer ones before anyone took them.
    pub skipped: u64,
    /// Frames that were damaged and left out.
    pub damaged: u64,
}

type Waker = Box<dyn Fn() + Send>;

struct Shared {
    info: Mutex<StreamInfo>,
    error: Mutex<Option<CaptureError>>,
    stopping: AtomicBool,
    frames: AtomicU64,
    skipped: AtomicU64,
    waker: Mutex<Option<Waker>>,
}

impl Shared {
    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(waker) = &*self.waker.lock() {
            waker();
        }
    }
}

/// Pictures that wait for the reader. With one, a reader that woke up a single picture late cost one.
const WAITING: usize = 3;

/// A running source. Dropping it stops the capture and releases the device or the portal session.
///
/// Frames wait in a channel that holds a few: a reader that is held up for a moment misses none,
/// and one that is slow gets the newest pictures, never a long queue of old ones. Screens send a frame
/// only when something changes, still pictures send exactly one, so keep the last frame and go on
/// showing it.
///
/// The channel disconnects when the source ends by itself; [`Self::error`] then says why.
pub struct CaptureStream {
    frames: VideoRx,
    shared: Arc<Shared>,
    stop: flume::Sender<()>,
    done: flume::Receiver<()>,
}

impl fmt::Debug for CaptureStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureStream")
            .field("info", &self.info())
            .field("error", &self.error())
            .finish_non_exhaustive()
    }
}

impl CaptureStream {
    /// A stream of frames that somebody else makes, for a stand-in of a camera. It ends with their sender.
    pub fn fed(
        frames: flume::Receiver<VideoFrame>,
        options: &CaptureOptions,
    ) -> Result<Self, CaptureError> {
        spawn(Backend::Generator, options, move |sink, stop| {
            sink.ready();
            loop {
                let next = flume::Selector::new()
                    .recv(&frames, Result::ok)
                    .recv(&stop.rx, |_| None)
                    .wait();
                match next {
                    Some(frame) => sink.deliver(frame),
                    None => return Ok(()),
                }
            }
        })
    }

    /// The frames. Clones of the receiver compete for frames, so a stream has one consumer, which
    /// passes them on ([`VideoFrame`] clones are cheap).
    pub fn frames(&self) -> &VideoRx {
        &self.frames
    }

    /// Size, backend, progress and counters at this moment.
    pub fn info(&self) -> StreamInfo {
        let mut info = self.shared.info.lock().clone();
        info.frames = self.shared.frames.load(Ordering::Relaxed);
        info.skipped = self.shared.skipped.load(Ordering::Relaxed);
        info
    }

    /// Why the source ended, or `None` while it runs.
    pub fn error(&self) -> Option<CaptureError> {
        self.shared.error.lock().clone()
    }

    /// Something to end this stream with from elsewhere, for a stand-in of a source that goes away.
    pub fn ender(&self) -> StreamEnder {
        StreamEnder {
            shared: self.shared.clone(),
            stop: self.stop.clone(),
        }
    }

    /// Whether frames can still come.
    pub fn is_running(&self) -> bool {
        !self.done.is_disconnected()
    }

    /// The next frame, or a [`CaptureError::Timeout`] that says how far the source has got. For
    /// tools and tests; an application waits on [`Self::frames`].
    pub fn next_frame(&self, timeout: Duration) -> Result<VideoFrame, CaptureError> {
        self.frames.recv_timeout(timeout).map_err(|error| {
            let timed_out = CaptureError::Timeout {
                stage: self.info().stage,
                waited: timeout,
            };
            match error {
                flume::RecvTimeoutError::Timeout => timed_out,
                flume::RecvTimeoutError::Disconnected => self
                    .error()
                    .unwrap_or(CaptureError::Ended("stopped".into())),
            }
        })
    }
}

/// Ends a [`CaptureStream`] as if its source had ended by itself.
#[derive(Clone)]
pub struct StreamEnder {
    shared: Arc<Shared>,
    stop: flume::Sender<()>,
}

impl StreamEnder {
    /// Ends it. [`CaptureStream::error`] then gives this reason.
    pub fn end(&self, reason: CaptureError) {
        self.shared.error.lock().get_or_insert(reason);
        // The mark first: a worker that wakes up without it takes this for an end of its own, and
        // writes another reason over the one given here.
        self.shared.stop();
        let _ = self.stop.try_send(());
    }
}

impl Drop for CaptureStream {
    fn drop(&mut self) {
        self.shared.stop();
        let _ = self.stop.try_send(());
        // The thread closes devices on its way out, and opening the same one again right after
        // this must work. A driver that hangs must not hang the caller, though.
        if self.done.recv_timeout(Duration::from_secs(3)) == Err(flume::RecvTimeoutError::Timeout) {
            log::warn!("a capture thread does not stop; leaving it behind");
        }
    }
}

/// Tells a worker when to stop.
pub(crate) struct StopSignal {
    rx: flume::Receiver<()>,
    shared: Arc<Shared>,
}

#[cfg_attr(
    not(any(target_os = "linux", windows, target_os = "macos")),
    allow(dead_code)
)]
impl StopSignal {
    pub(crate) fn is_set(&self) -> bool {
        self.shared.stopping.load(Ordering::Acquire)
    }

    /// Sleeps until `deadline`, or returns true early when it is time to stop.
    pub(crate) fn wait_until(&self, deadline: Instant) -> bool {
        self.is_set()
            || self.rx.recv_deadline(deadline) != Err(flume::RecvTimeoutError::Timeout)
            || self.is_set()
    }

    /// Sleeps for `time`, or returns true early when it is time to stop.
    pub(crate) fn wait(&self, time: Duration) -> bool {
        self.wait_until(Instant::now() + time)
    }

    /// Blocks until it is time to stop.
    pub(crate) fn wait_forever(&self) {
        if !self.is_set() {
            let _ = self.rx.recv();
        }
    }

    /// For waiting on this and something else at once.
    #[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
    pub(crate) fn receiver(&self) -> &flume::Receiver<()> {
        &self.rx
    }

    /// Calls `waker` from another thread when it is time to stop, at once if it already is. For
    /// workers that block in something other than the methods above.
    pub(crate) fn on_stop(&self, waker: impl Fn() + Send + 'static) {
        let mut slot = self.shared.waker.lock();
        if self.is_set() {
            waker();
        }
        *slot = Some(Box::new(waker));
    }

    /// Forgets the waker, which may refer to something about to go away.
    pub(crate) fn clear_waker(&self) {
        *self.shared.waker.lock() = None;
    }
}

/// Reuses frame buffers: allocating 8 MB at 60 Hz costs more in page faults than the copy itself.
#[derive(Clone, Default)]
struct BufferPool(Arc<Mutex<Vec<Vec<u8>>>>);

impl BufferPool {
    /// Buffers kept for reuse; more only exist while someone holds on to frames.
    const KEEP: usize = 6;

    fn take(&self) -> PooledBuffer {
        PooledBuffer {
            data: self.0.lock().pop().unwrap_or_default(),
            pool: self.clone(),
        }
    }
}

struct PooledBuffer {
    data: Vec<u8>,
    pool: BufferPool,
}

impl AsRef<[u8]> for PooledBuffer {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for PooledBuffer {
    fn drop(&mut self) {
        let mut free = self.pool.0.lock();
        if free.len() < BufferPool::KEEP {
            free.push(std::mem::take(&mut self.data));
        }
    }
}

/// Where backends put their pictures.
pub(crate) struct Sink {
    tx: LossySender<VideoFrame>,
    ready: Option<flume::Sender<()>>,
    shared: Arc<Shared>,
    pool: BufferPool,
    max_size: Option<Size>,
    scaler: RefCell<Scaler>,
    interval: Duration,
    next_due: Option<Duration>,
    held_back: Option<VideoFrame>,
}

#[cfg_attr(
    not(any(target_os = "linux", windows, target_os = "macos")),
    allow(dead_code)
)]
impl Sink {
    /// Reports progress.
    pub(crate) fn stage(&self, stage: Stage) {
        let mut info = self.shared.info.lock();
        if stage > info.stage {
            log::debug!("{:?} source: {stage}", info.backend);
            info.stage = stage;
        }
    }

    /// Describes what the backend delivers. Repeating it is fine.
    pub(crate) fn describe(&self, format: impl Into<String>, source_size: Size) {
        let mut info = self.shared.info.lock();
        let format = format.into();
        if info.format == format && info.source_size == Some(source_size) {
            return;
        }
        info.format = format;
        info.source_size = Some(source_size);
        log::debug!("{:?} source: {} {source_size}", info.backend, info.format);
    }

    /// Lets the call that opened the source return successfully.
    pub(crate) fn ready(&mut self) {
        self.stage(Stage::Connected);
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
    }

    /// Counts a picture that could not be used.
    pub(crate) fn damaged(&self) {
        self.shared.info.lock().damaged += 1;
    }

    /// The time between frames that was asked for.
    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    /// Converts a picture, or the `crop` part of it, and delivers it at once.
    pub(crate) fn send(
        &mut self,
        image: &RawImage<'_>,
        crop: Option<Crop>,
        pts: Duration,
    ) -> Result<(), CaptureError> {
        let frame = self.convert(image, crop, pts)?;
        self.deliver(frame);
        Ok(())
    }

    /// Whether a picture at `pts` would come too early, for sources whose pictures never stop and
    /// can simply be left out before the work of decoding them.
    pub(crate) fn too_early(&self, pts: Duration) -> bool {
        self.next_due
            .is_some_and(|due| pts + self.tolerance() < due)
    }

    /// When [`Self::flush`] should be called, if a picture is held back.
    #[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
    pub(crate) fn held_back_until(&self) -> Option<Duration> {
        self.held_back.as_ref().and(self.next_due)
    }

    /// Delivers a picture that was held back once its time has come. Call it about once per
    /// [`Self::interval`].
    #[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
    pub(crate) fn flush(&mut self, now: Duration) {
        if self.next_due.is_none_or(|due| now >= due)
            && let Some(frame) = self.held_back.take()
        {
            self.schedule(now);
            self.deliver(frame);
        }
    }

    /// Converts a picture to a BGRA frame in a reused buffer, scaled to the size limit.
    fn convert(
        &self,
        image: &RawImage<'_>,
        crop: Option<Crop>,
        pts: Duration,
    ) -> Result<VideoFrame, CaptureError> {
        self.convert_with(image, crop, pts, |_, size| size)
    }

    /// The same, with changes to the packed BGRA pixels before they are scaled. `edit` returns the
    /// new size.
    pub(crate) fn convert_with(
        &self,
        image: &RawImage<'_>,
        crop: Option<Crop>,
        pts: Duration,
        edit: impl FnOnce(&mut Vec<u8>, Size) -> Size,
    ) -> Result<VideoFrame, CaptureError> {
        let mut buffer = self.pool.take();
        let size = convert::to_bgra(image, crop, &mut buffer.data)?;
        let size = edit(&mut buffer.data, size);
        self.finish(buffer, size, pts)
    }

    /// Makes a frame of packed BGRA pixels that the backend writes itself.
    pub(crate) fn draw(
        &self,
        size: Size,
        pts: Duration,
        draw: impl FnOnce(&mut Vec<u8>) -> Result<(), CaptureError>,
    ) -> Result<VideoFrame, CaptureError> {
        let mut buffer = self.pool.take();
        draw(&mut buffer.data)?;
        self.finish(buffer, size, pts)
    }

    fn finish(
        &self,
        mut buffer: PooledBuffer,
        mut size: Size,
        pts: Duration,
    ) -> Result<VideoFrame, CaptureError> {
        if let Some(limit) = self.max_size {
            let target = size.fit(limit);
            if target != size {
                let mut scaled = self.pool.take();
                self.scaler
                    .borrow_mut()
                    .shrink(&buffer.data, size, target, &mut scaled.data);
                (buffer, size) = (scaled, target);
            }
        }
        Ok(VideoFrame::packed(
            size.width,
            size.height,
            PixelFormat::Bgra8,
            bytes::Bytes::from_owner(buffer),
            pts,
        )?)
    }

    /// Hands a finished frame over.
    pub(crate) fn deliver(&mut self, frame: VideoFrame) {
        let size = Size::new(frame.width(), frame.height());
        {
            let mut info = self.shared.info.lock();
            info.size = Some(size);
            info.stage = Stage::Streaming;
        }
        self.shared.frames.fetch_add(1, Ordering::Relaxed);
        // The other side being gone is noticed through the stop signal.
        if let Ok(replaced) = self.tx.send(frame) {
            self.shared
                .skipped
                .fetch_add(replaced as u64, Ordering::Relaxed);
        }
    }

    /// Hands a finished frame over, for sources that may be faster than asked and may pause: a
    /// picture that comes too early waits until [`Self::flush`] or is replaced by the next one. The
    /// last picture before a pause is therefore never lost.
    #[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
    pub(crate) fn deliver_paced(&mut self, frame: VideoFrame) {
        if self.too_early(frame.pts()) {
            self.held_back = Some(frame);
        } else {
            self.held_back = None;
            self.schedule(frame.pts());
            self.deliver(frame);
        }
    }

    /// Notes that a frame at `pts` was delivered. Backends that use [`Self::too_early`] call it.
    pub(crate) fn schedule(&mut self, pts: Duration) {
        // Counting from when the frame was due keeps the average rate exact with a source that
        // jitters, but does not catch up after a pause.
        let due = self
            .next_due
            .filter(|due| pts < *due + self.interval)
            .unwrap_or(pts);
        self.next_due = Some(due + self.interval);
    }

    fn tolerance(&self) -> Duration {
        self.interval / 4
    }
}

/// Runs `work` on a thread and waits until it calls [`Sink::ready`], fails, or takes longer than
/// the options allow.
pub(crate) fn spawn(
    backend: Backend,
    options: &CaptureOptions,
    work: impl FnOnce(&mut Sink, &StopSignal) -> Result<(), CaptureError> + Send + 'static,
) -> Result<CaptureStream, CaptureError> {
    let (tx, frames) = lossy_channel(WAITING);
    let (stop, stop_rx) = flume::bounded(1);
    let (ready_tx, ready) = flume::bounded(1);
    let (done_tx, done) = flume::bounded::<()>(0);
    let shared = Arc::new(Shared {
        info: Mutex::new(StreamInfo {
            backend,
            stage: Stage::Starting,
            size: None,
            source_size: None,
            format: String::new(),
            frames: 0,
            skipped: 0,
            damaged: 0,
        }),
        error: Mutex::new(None),
        stopping: AtomicBool::new(false),
        frames: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        waker: Mutex::new(None),
    });
    let mut sink = Sink {
        tx,
        ready: Some(ready_tx),
        shared: shared.clone(),
        pool: BufferPool::default(),
        max_size: options.max_size,
        scaler: RefCell::default(),
        interval: options.frame_rate.interval(),
        next_due: None,
        held_back: None,
    };
    let signal = StopSignal {
        rx: stop_rx,
        shared: shared.clone(),
    };
    let stream = CaptureStream {
        frames,
        shared: shared.clone(),
        stop,
        done,
    };
    std::thread::Builder::new()
        .name(format!("capture-{backend:?}").to_lowercase())
        .spawn(move || {
            let result = work(&mut sink, &signal);
            if !signal.is_set() {
                let error = result
                    .err()
                    .unwrap_or_else(|| CaptureError::Ended("it stopped sending pictures".into()));
                log::info!("{backend:?} source ended: {error}");
                *shared.error.lock() = Some(error);
            }
            signal.clear_waker();
            // In this order: whoever sees the channel close finds the error in place.
            drop(sink);
            drop(done_tx);
        })
        .map_err(|error| CaptureError::backend("cannot start a capture thread", error))?;
    match ready.recv_timeout(options.timeout) {
        Ok(()) => Ok(stream),
        Err(flume::RecvTimeoutError::Timeout) => Err(CaptureError::Timeout {
            stage: stream.info().stage,
            waited: options.timeout,
        }),
        Err(flume::RecvTimeoutError::Disconnected) => Err(stream
            .error()
            .unwrap_or_else(|| CaptureError::Ended("it did not start".into()))),
    }
}

/// The `MediaClock` time of an OS timestamp, given what that OS clock shows now. Timestamps from
/// the future or from long ago belong to some other clock and are replaced by the present.
#[cfg_attr(
    not(any(target_os = "linux", windows, target_os = "macos")),
    allow(dead_code)
)]
pub(crate) fn pts_from(os_now: Duration, os_captured: Duration) -> Duration {
    match os_now.checked_sub(os_captured) {
        Some(age) if age < Duration::from_secs(2) => MediaClock::ago(age),
        _ => MediaClock::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Layout;
    use crate::source::FrameRate;

    fn options() -> CaptureOptions {
        CaptureOptions {
            frame_rate: FrameRate::new(10, 1),
            timeout: Duration::from_secs(5),
            ..CaptureOptions::default()
        }
    }

    fn pixel(value: u8) -> [u8; 4] {
        [value, value, value, 255]
    }

    fn send(sink: &mut Sink, value: u8, millis: u64) {
        let data = pixel(value);
        let image = RawImage::packed(&data, Size::new(1, 1), Layout::Bgra);
        let frame = sink.convert(&image, None, Duration::from_millis(millis));
        sink.deliver_paced(frame.unwrap());
    }

    #[test]
    fn slow_consumers_get_the_newest_frames() {
        let stream = spawn(Backend::Generator, &options(), |sink, stop| {
            for value in 0..10 {
                let data = pixel(value);
                let image = RawImage::packed(&data, Size::new(1, 1), Layout::Bgra);
                sink.send(&image, None, Duration::ZERO)?;
            }
            sink.ready();
            stop.wait_forever();
            Ok(())
        })
        .unwrap();
        let waiting: Vec<u8> = stream.frames().drain().map(|it| it.data()[0]).collect();
        assert_eq!(waiting, [7, 8, 9]);
        let info = stream.info();
        assert_eq!((info.frames, info.skipped), (10, 10 - WAITING as u64));
        assert_eq!(info.stage, Stage::Streaming);
        assert!(stream.is_running());
    }

    #[test]
    fn a_stand_in_passes_on_what_it_gets() {
        let (sender, frames) = flume::unbounded();
        let stream = CaptureStream::fed(frames.clone(), &options()).unwrap();
        let frame = |value| {
            let format = PixelFormat::Bgra8;
            VideoFrame::packed(1, 1, format, pixel(value).to_vec(), Duration::ZERO).unwrap()
        };
        for value in [1, 2] {
            sender.send(frame(value)).unwrap();
            let got = stream.next_frame(Duration::from_secs(5)).unwrap();
            assert_eq!(got.data()[0], value);
        }
        drop(stream);
        // It can be opened again, and ends with whoever sends.
        let stream = CaptureStream::fed(frames, &options()).unwrap();
        drop(sender);
        let ended = stream.next_frame(Duration::from_secs(5)).unwrap_err();
        assert!(matches!(ended, CaptureError::Ended(_)), "{ended}");
    }

    #[test]
    fn pacing_keeps_the_last_frame_of_a_burst() {
        let (tx, rx) = flume::unbounded();
        let _stream = spawn(Backend::Generator, &options(), move |sink, _| {
            let mut seen = Vec::new();
            let mut take = |sink: &Sink| {
                let count = sink.shared.frames.load(Ordering::Relaxed);
                seen.push(count);
            };
            send(sink, 1, 1000); // delivered
            take(sink);
            send(sink, 2, 1020); // held back
            send(sink, 3, 1040); // replaces it
            take(sink);
            sink.flush(Duration::from_millis(1060)); // not yet
            take(sink);
            sink.flush(Duration::from_millis(1100)); // now
            take(sink);
            sink.flush(Duration::from_millis(1300)); // nothing left
            take(sink);
            send(sink, 4, 5000); // no catching up after a pause
            send(sink, 5, 5050);
            take(sink);
            tx.send(seen).unwrap();
            sink.ready();
            Ok(())
        });
        let counts = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(counts, [1, 1, 1, 2, 2, 3]);
    }

    #[test]
    fn errors_while_opening_are_returned() {
        let result = spawn(Backend::Generator, &options(), |_, _| {
            Err(CaptureError::Cancelled)
        });
        assert_eq!(result.unwrap_err(), CaptureError::Cancelled);
    }

    #[test]
    fn a_timeout_names_the_stage() {
        let options = CaptureOptions {
            timeout: Duration::from_millis(50),
            ..options()
        };
        let result = spawn(Backend::Portal, &options, |sink, stop| {
            sink.stage(Stage::Picker);
            stop.wait_forever();
            Ok(())
        });
        assert!(matches!(
            result.unwrap_err(),
            CaptureError::Timeout {
                stage: Stage::Picker,
                ..
            }
        ));
    }

    #[test]
    fn errors_after_opening_end_the_stream() {
        let stream = spawn(Backend::Generator, &options(), |sink, _| {
            sink.ready();
            Err(CaptureError::Ended("unplugged".into()))
        })
        .unwrap();
        let error = CaptureError::Ended("unplugged".into());
        assert_eq!(
            stream.next_frame(Duration::from_secs(5)).unwrap_err(),
            error
        );
        assert_eq!(stream.error(), Some(error));
    }

    #[test]
    fn a_stream_can_be_ended_from_elsewhere() {
        let stream = spawn(Backend::Generator, &options(), |sink, stop| {
            sink.ready();
            stop.wait_forever();
            Ok(())
        })
        .unwrap();
        assert!(stream.is_running());
        stream.ender().end(CaptureError::Stopped);
        let ended = stream.next_frame(Duration::from_secs(5));
        assert_eq!(ended.unwrap_err(), CaptureError::Stopped);
    }

    #[test]
    fn a_worker_is_marked_as_stopped_before_it_is_woken() {
        // Woken without the mark, it would replace the reason that was given with one of its own.
        let (tx, rx) = flume::bounded(1);
        let stream = spawn(Backend::Generator, &options(), move |sink, stop| {
            let waiting = stop.receiver().clone();
            stop.on_stop(move || {
                // Called right after the mark was made.
                let _ = tx.try_send(waiting.is_empty());
            });
            sink.ready();
            while !stop.is_set() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        })
        .unwrap();
        stream.ender().end(CaptureError::Stopped);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
        let ended = stream.next_frame(Duration::from_secs(5));
        assert_eq!(ended.unwrap_err(), CaptureError::Stopped);
    }

    #[test]
    fn dropping_wakes_and_joins_the_worker() {
        let (tx, rx) = flume::unbounded();
        let stream = spawn(Backend::Generator, &options(), move |sink, stop| {
            let (wake, woken) = flume::bounded(1);
            stop.on_stop(move || {
                let _ = wake.try_send(());
            });
            sink.ready();
            woken.recv().unwrap();
            tx.send(stop.is_set()).unwrap();
            Ok(())
        })
        .unwrap();
        drop(stream);
        assert_eq!(rx.try_recv(), Ok(true));
    }

    #[test]
    fn the_size_limit_applies() {
        let options = CaptureOptions {
            max_size: Some(Size::new(2, 2)),
            ..options()
        };
        let stream = spawn(Backend::Generator, &options, |sink, stop| {
            let data = [100u8, 100, 100, 255].repeat(8 * 4);
            let image = RawImage::packed(&data, Size::new(8, 4), Layout::Bgra);
            sink.send(&image, None, Duration::ZERO)?;
            sink.ready();
            stop.wait_forever();
            Ok(())
        })
        .unwrap();
        let frame = stream.next_frame(Duration::from_secs(1)).unwrap();
        assert_eq!((frame.width(), frame.height()), (2, 1));
        assert_eq!(&frame.data()[..4], [100, 100, 100, 255]);
    }

    #[test]
    fn foreign_timestamps_are_ignored() {
        let second = Duration::from_secs(1);
        let now = MediaClock::now();
        assert!(pts_from(100 * second, 99 * second) < now);
        assert!(pts_from(100 * second, 5 * second) >= now);
        assert!(pts_from(5 * second, 100 * second) >= now);
    }
}
