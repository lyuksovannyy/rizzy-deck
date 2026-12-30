//! The camera and the thread that keeps it running.

use crate::backend::{self, Negotiated, Output};
use crate::{
    BackendKind, BackendPreference, CameraDevice, Converter, Fit, OutputFormat, Pacer, VcamError,
    pattern,
};
use deck_core::bus::Bus;
use deck_core::flume;
use deck_core::media::VideoFrame;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a camera that nobody watches still gets a frame. A program that opens it sees this one
/// first, before the full rate starts again.
const UNWATCHED_INTERVAL: Duration = Duration::from_millis(500);
/// Without a frame for this long (or three frames, if that is longer), the producer has paused.
const PAUSED_AFTER: Duration = Duration::from_millis(500);
/// After this many frames without a miss, the producer is taken to run at the rate of the camera.
const STEADY: u32 = 8;

/// What camera to be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VcamConfig {
    /// The name other programs show. v4l2loopback and OBS cameras got theirs when they were
    /// installed and keep it; among several devices, one with this name is preferred.
    pub name: String,
    /// Width in pixels, rounded down to an even number.
    pub width: u32,
    /// Height in pixels, rounded down to an even number.
    pub height: u32,
    /// Frames per second, 1 to 240.
    pub fps: u32,
    /// Which way to go about it.
    pub backend: BackendPreference,
    /// A particular device, as [`CameraDevice::path`] gives it: `/dev/video10` for v4l2loopback.
    /// [`BackendPreference::Auto`] then uses no other backend, so opening fails if the device cannot
    /// be used. PipeWire, Media Foundation and macOS have no such paths and ignore it.
    pub device: Option<PathBuf>,
    /// The pixel format, for the backends that leave a choice: v4l2loopback uses exactly this one,
    /// PipeWire offers it first.
    pub format: OutputFormat,
    /// How frames of another shape fill the picture.
    pub fit: Fit,
    /// Show the placeholder when no frame came for this long. With `None`, the last frame stays
    /// until [`VirtualCamera::clear`]: a screen capture that sends nothing while nothing changes is
    /// not idle.
    pub idle_after: Option<Duration>,
}

impl Default for VcamConfig {
    fn default() -> Self {
        Self {
            name: "Rizzy Deck Camera".to_owned(),
            width: 1280,
            height: 720,
            fps: 30,
            backend: BackendPreference::Auto,
            device: None,
            format: OutputFormat::default(),
            fit: Fit::default(),
            idle_after: None,
        }
    }
}

impl VcamConfig {
    fn validated(mut self) -> Result<Self, VcamError> {
        self.width &= !1;
        self.height &= !1;
        let size = 16..=8192;
        if !size.contains(&self.width) || !size.contains(&self.height) {
            return Err(VcamError::BadConfig(format!(
                "a camera of {}x{} is not possible, both sides must be 16 to 8192 pixels",
                self.width, self.height
            )));
        }
        if !(1..=240).contains(&self.fps) {
            return Err(VcamError::BadConfig(format!(
                "a camera with {} frames per second is not possible, 1 to 240 are",
                self.fps
            )));
        }
        if self.name.trim().is_empty() || self.name.contains('\0') {
            return Err(VcamError::BadConfig("a camera needs a name".to_owned()));
        }
        Ok(self)
    }
}

/// What the camera shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// The placeholder: no frame has come yet, or the camera was cleared.
    Placeholder,
    /// The frames that keep coming.
    Live,
    /// The last frame, again and again, because no new one has come for a moment.
    Held,
}

/// How a camera is doing, see [`VirtualCamera::status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcamStatus {
    /// What provides the camera.
    pub backend: BackendKind,
    /// The name other programs show, and where the camera is.
    pub device: CameraDevice,
    /// The pixel format programs get.
    pub format: OutputFormat,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// How many programs watch, or `None` if the backend cannot tell. v4l2loopback serves one
    /// program at a time, so it never says more than one.
    pub consumers: Option<u32>,
    /// What the camera shows.
    pub picture: Picture,
    /// Frames taken from the producer. Fewer than it sent, if it is faster than the camera.
    pub frames_received: u64,
    /// Frames given to the camera, repeated ones included. While nobody watches, only two per
    /// second are.
    pub frames_written: u64,
    /// Frames the camera should have shown but did not, because converting them took longer than
    /// there is time at this rate, or this computer had no time for it. If it keeps growing, fewer
    /// frames per second than [`Self::fps`] arrive.
    pub frames_skipped: u64,
    /// Why the camera stopped, if it did. Open a new one to go on.
    pub failure: Option<String>,
}

/// Something about the camera changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcamEvent {
    /// Programs began or stopped watching.
    Consumers(Option<u32>),
    /// The camera shows something else.
    Picture(Picture),
    /// The programs negotiated another size or format.
    Format {
        /// The pixel format.
        format: OutputFormat,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Frames per second.
        fps: u32,
    },
    /// The camera is gone, with the reason. It is the last event.
    Failed(String),
}

#[derive(Default)]
struct Inbox {
    frame: Option<VideoFrame>,
    placeholder: Option<VideoFrame>,
    clear: bool,
    stop: bool,
    /// The worker is late for a frame and wants to be woken by it.
    expecting: bool,
    /// The worker has ended.
    closed: bool,
}

struct Shared {
    inbox: Mutex<Inbox>,
    wake: Condvar,
    status: Mutex<Option<VcamStatus>>,
    events: Bus<VcamEvent>,
}

impl Shared {
    fn inbox(&self) -> MutexGuard<'_, Inbox> {
        // Nothing can panic while holding it, and its fields are independent of each other.
        self.inbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut VcamStatus)) {
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(status) = status.as_mut() {
            change(status);
        }
    }
}

/// A camera that other programs can use, fed with [`VideoFrame`]s.
///
/// It runs at its own steady rate, whatever the producer does: a faster one has frames skipped, and
/// for a slower or paused one the last frame is repeated. Dropping it removes the camera, or gives
/// the device back.
///
/// ```no_run
/// use deck_core::media::MediaClock;
/// use deck_vcam::{TestPattern, VcamConfig, VirtualCamera};
///
/// let camera = VirtualCamera::open(VcamConfig::default())?;
/// let sink = camera.sink();
/// for number in 0..300 {
///     sink.send(TestPattern::new(1280, 720).frame(number, MediaClock::now()))?;
///     std::thread::sleep(std::time::Duration::from_millis(33));
/// }
/// # Ok::<(), deck_vcam::VcamError>(())
/// ```
pub struct VirtualCamera {
    shared: Arc<Shared>,
    initial: VcamStatus,
    worker: Option<JoinHandle<()>>,
}

/// Sends frames to a [`VirtualCamera`]. Cheap to clone and to hand to another thread.
#[derive(Clone)]
pub struct VcamSink {
    shared: Arc<Shared>,
}

impl VcamSink {
    /// Shows a frame of any size and format at the next opportunity.
    ///
    /// Never waits. If the one before has not been shown yet, this one takes its place, so there is
    /// no queue that could add latency. Fails once the camera is closed or has failed.
    pub fn send(&self, frame: VideoFrame) -> Result<(), VcamError> {
        let mut inbox = self.shared.inbox();
        if inbox.closed {
            return Err(VcamError::Closed);
        }
        inbox.clear = false;
        let replaced = inbox.frame.replace(frame);
        let expected = std::mem::take(&mut inbox.expecting);
        drop(inbox);
        if expected {
            self.shared.wake.notify_all();
        }
        // Freeing megabytes takes time that the worker need not wait for.
        drop(replaced);
        Ok(())
    }
}

impl VirtualCamera {
    /// Makes the camera appear, showing the placeholder.
    ///
    /// With [`BackendPreference::Auto`] and nothing available, the error is about the first backend
    /// in the list that the user can do something about, and [`VcamError::setup`] tells what.
    pub fn open(config: VcamConfig) -> Result<Self, VcamError> {
        let config = config.validated()?;
        Self::start(config, backend::open)
    }

    fn start(
        config: VcamConfig,
        open: impl FnOnce(&VcamConfig) -> Result<Box<dyn Output>, VcamError> + Send + 'static,
    ) -> Result<Self, VcamError> {
        let shared = Arc::new(Shared {
            inbox: Mutex::default(),
            wake: Condvar::new(),
            status: Mutex::default(),
            events: Bus::new(),
        });
        let (opened, result) = flume::bounded(1);
        let worker_shared = shared.clone();
        // Backends may be bound to the thread that made them (COM), so the worker makes its own.
        let worker = std::thread::Builder::new()
            .name("deck-vcam".to_owned())
            .spawn(move || {
                let shared = worker_shared;
                let mut worker = match open(&config) {
                    Ok(output) => Worker::new(shared.clone(), config, output),
                    Err(error) => {
                        // Fails only if `start` is gone, and then nobody wants to know.
                        let _ = opened.send(Err(error));
                        return;
                    }
                };
                let status = worker.initial_status();
                *shared.status.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(status.clone());
                let _ = opened.send(Ok(status));
                let result = worker.run();
                let mut inbox = shared.inbox();
                inbox.closed = true;
                inbox.frame = None;
                drop(inbox);
                if let Err(error) = result {
                    log::error!("the virtual camera stopped: {error}");
                    let reason = error.to_string();
                    shared.update(|status| status.failure = Some(reason.clone()));
                    shared.events.publish(VcamEvent::Failed(reason));
                }
            })
            .map_err(|error| VcamError::io("cannot start the camera thread", error))?;
        match result.recv() {
            Ok(Ok(initial)) => Ok(Self {
                shared,
                initial,
                worker: Some(worker),
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(VcamError::Internal("the camera thread panicked")),
        }
    }

    /// A handle that sends frames, for the thread that makes them.
    pub fn sink(&self) -> VcamSink {
        VcamSink {
            shared: self.shared.clone(),
        }
    }

    /// Shows a frame, see [`VcamSink::send`].
    pub fn send(&self, frame: VideoFrame) -> Result<(), VcamError> {
        self.sink().send(frame)
    }

    /// Goes back to the placeholder until the next frame.
    pub fn clear(&self) {
        let mut inbox = self.shared.inbox();
        inbox.clear = true;
        inbox.frame = None;
    }

    /// Uses another picture as the placeholder.
    pub fn set_placeholder(&self, picture: VideoFrame) {
        self.shared.inbox().placeholder = Some(picture);
    }

    /// How the camera is doing now.
    pub fn status(&self) -> VcamStatus {
        self.shared
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| self.initial.clone())
    }

    /// Changes from now on. A receiver that is not read loses events instead of blocking the camera;
    /// [`Self::status`] always has the truth.
    pub fn events(&self) -> flume::Receiver<VcamEvent> {
        self.shared.events.subscribe()
    }

    /// Removes the camera and waits until it is gone. Dropping does the same.
    pub fn close(self) {}
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        self.shared.inbox().stop = true;
        self.shared.wake.notify_all();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            log::error!("the camera thread panicked");
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    config: VcamConfig,
    output: Box<dyn Output>,
    negotiated: Negotiated,
    converter: Converter,
    /// The frame on show; `None` is the placeholder.
    current: Option<VideoFrame>,
    /// When it came.
    since: Instant,
    /// A placeholder the user chose.
    placeholder: Option<VideoFrame>,
    picture: Picture,
    consumers: Option<u32>,
    /// `current` in the negotiated format, unless `stale`.
    data: Vec<u8>,
    stale: bool,
    last_write: Option<Instant>,
    /// Frames shown since the producer last missed one.
    streak: u32,
}

impl Worker {
    fn new(shared: Arc<Shared>, config: VcamConfig, output: Box<dyn Output>) -> Self {
        let negotiated = output.negotiated();
        Self {
            shared,
            converter: Converter::new(negotiated.width, negotiated.height, config.fit),
            config,
            output,
            negotiated,
            current: None,
            since: Instant::now(),
            placeholder: None,
            picture: Picture::Placeholder,
            consumers: None,
            data: Vec::new(),
            stale: true,
            last_write: None,
            streak: 0,
        }
    }

    fn initial_status(&mut self) -> VcamStatus {
        // An error here comes back in `run`.
        self.consumers = self.output.consumers().unwrap_or(None);
        VcamStatus {
            backend: self.output.kind(),
            device: self.output.device(),
            format: self.negotiated.format,
            width: self.negotiated.width,
            height: self.negotiated.height,
            fps: self.negotiated.fps,
            consumers: self.consumers,
            picture: self.picture,
            frames_received: 0,
            frames_written: 0,
            frames_skipped: 0,
            failure: None,
        }
    }

    fn run(&mut self) -> Result<(), VcamError> {
        let mut pacer = Pacer::new(self.negotiated.fps, Instant::now());
        loop {
            let deadline = pacer.deadline();
            let Some(mut arrived) = self.wait(deadline, false) else {
                return Ok(());
            };
            // A producer with the same rate as the camera may deliver just around the deadlines,
            // where chance would decide between a repeated and a dropped frame, over and over. So
            // wait a little for a frame that should be here, and move the deadlines behind it.
            if !arrived && self.streak >= STEADY {
                let interval = pacer.interval();
                let Some(late) = self.wait(deadline + interval / 4, true) else {
                    return Ok(());
                };
                if late {
                    let by = Instant::now().saturating_duration_since(deadline);
                    pacer.delay(by + interval / 8);
                    arrived = true;
                }
            }
            self.streak = if arrived {
                self.streak.saturating_add(1)
            } else {
                0
            };
            let now = Instant::now();
            self.choose_picture(arrived, now);
            let fps = self.negotiated.fps;
            self.renegotiate();
            if self.negotiated.fps != fps {
                pacer = Pacer::new(self.negotiated.fps, now);
            }
            self.count_consumers()?;
            self.show(now)?;
            let skipped = pacer.advance(Instant::now());
            if skipped > 0 {
                log::debug!("the virtual camera was too slow for {skipped} frames");
                self.shared
                    .update(|status| status.frames_skipped += skipped);
            }
        }
    }

    /// Sleeps until the deadline, or only until a frame comes if one is `expected`. Returns whether
    /// there is a new frame, or `None` to stop.
    fn wait(&mut self, deadline: Instant, expected: bool) -> Option<bool> {
        let mut inbox = self.shared.inbox();
        loop {
            if inbox.stop {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || (expected && inbox.frame.is_some()) {
                break;
            }
            inbox.expecting = expected;
            inbox = self
                .shared
                .wake
                .wait_timeout(inbox, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        inbox.expecting = false;
        if let Some(picture) = inbox.placeholder.take() {
            self.placeholder = Some(picture);
            self.stale |= self.current.is_none();
        }
        if std::mem::take(&mut inbox.clear) && self.current.take().is_some() {
            self.stale = true;
        }
        let frame = inbox.frame.take();
        drop(inbox);
        let arrived = frame.is_some();
        if arrived {
            self.current = frame;
            self.stale = true;
        }
        Some(arrived)
    }

    fn choose_picture(&mut self, arrived: bool, now: Instant) {
        if arrived {
            self.since = now;
        }
        let age = now - self.since;
        if self.config.idle_after.is_some_and(|limit| age >= limit) && self.current.take().is_some()
        {
            self.stale = true;
        }
        let paused = PAUSED_AFTER.max(Duration::from_secs(3) / self.negotiated.fps.max(1));
        let picture = match self.current {
            None => Picture::Placeholder,
            Some(_) if age < paused => Picture::Live,
            Some(_) => Picture::Held,
        };
        let changed = std::mem::replace(&mut self.picture, picture) != picture;
        if changed || arrived {
            self.shared.update(|status| {
                status.picture = picture;
                status.frames_received += u64::from(arrived);
            });
        }
        if changed {
            self.shared.events.publish(VcamEvent::Picture(picture));
        }
    }

    fn renegotiate(&mut self) {
        let new = self.output.negotiated();
        let old = std::mem::replace(&mut self.negotiated, new);
        if new == old {
            return;
        }
        if (new.width, new.height) != (old.width, old.height) {
            self.converter = Converter::new(new.width, new.height, self.config.fit);
        }
        self.stale = true;
        let Negotiated {
            format,
            width,
            height,
            fps,
        } = new;
        log::info!("the virtual camera now has {width}x{height} {format} at {fps} fps");
        self.shared.update(|status| {
            (status.format, status.fps) = (format, fps);
            (status.width, status.height) = (width, height);
        });
        self.shared.events.publish(VcamEvent::Format {
            format,
            width,
            height,
            fps,
        });
    }

    fn count_consumers(&mut self) -> Result<(), VcamError> {
        let consumers = self.output.consumers()?;
        if consumers != self.consumers {
            self.consumers = consumers;
            log::debug!("programs watching the virtual camera: {consumers:?}");
            self.shared.update(|status| status.consumers = consumers);
            self.shared
                .events
                .publish(VcamEvent::Consumers(self.consumers));
        }
        Ok(())
    }

    fn show(&mut self, now: Instant) -> Result<(), VcamError> {
        let unwatched = self.consumers == Some(0);
        if unwatched
            && self
                .last_write
                .is_some_and(|last| now - last < UNWATCHED_INTERVAL)
        {
            return Ok(());
        }
        if self.stale {
            let Negotiated {
                width,
                height,
                format,
                ..
            } = self.negotiated;
            let frame = self.current.as_ref().unwrap_or_else(|| {
                self.placeholder
                    .get_or_insert_with(|| pattern::placeholder(width, height))
            });
            self.converter.convert(frame, format, &mut self.data)?;
            self.stale = false;
        }
        self.output.write(&self.data, self.negotiated)?;
        self.last_write = Some(now);
        self.shared.update(|status| status.frames_written += 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::media::PixelFormat;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    struct Fake {
        /// Time and first byte (the brightness of the top left pixel) of every write.
        writes: Mutex<Vec<(Instant, usize, u8)>>,
        consumers: AtomicU32,
        width: AtomicU32,
        broken: AtomicU32,
        /// Milliseconds that a write takes.
        slow: AtomicU32,
    }

    struct FakeOutput(Arc<Fake>);

    impl Output for FakeOutput {
        fn kind(&self) -> BackendKind {
            BackendKind::PipeWire
        }

        fn device(&self) -> CameraDevice {
            CameraDevice {
                name: "fake".into(),
                path: PathBuf::new(),
                free: None,
                exclusive_caps: None,
            }
        }

        fn negotiated(&self) -> Negotiated {
            Negotiated {
                format: OutputFormat::Nv12,
                width: self.0.width.load(Ordering::SeqCst),
                height: 32,
                fps: 100,
            }
        }

        fn consumers(&mut self) -> Result<Option<u32>, VcamError> {
            Ok(Some(self.0.consumers.load(Ordering::SeqCst)))
        }

        fn write(&mut self, data: &[u8], made_for: Negotiated) -> Result<(), VcamError> {
            let Negotiated {
                format,
                width,
                height,
                ..
            } = made_for;
            assert_eq!(data.len(), format.frame_len(width, height));
            let slow = self.0.slow.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(slow.into()));
            if self.0.broken.load(Ordering::SeqCst) != 0 {
                return Err(VcamError::backend("cannot write", "unplugged"));
            }
            let mut writes = self.0.writes.lock().unwrap();
            writes.push((Instant::now(), data.len(), data[0]));
            Ok(())
        }
    }

    fn open(idle_after: Option<Duration>) -> (Arc<Fake>, VirtualCamera) {
        let fake = Arc::new(Fake::default());
        fake.consumers.store(1, Ordering::SeqCst);
        fake.width.store(64, Ordering::SeqCst);
        let config = VcamConfig {
            idle_after,
            ..VcamConfig::default()
        };
        let output = fake.clone();
        let camera =
            VirtualCamera::start(config, move |_| Ok(Box::new(FakeOutput(output)))).unwrap();
        (fake, camera)
    }

    fn white() -> VideoFrame {
        VideoFrame::packed(8, 4, PixelFormat::Bgra8, vec![255; 128], Duration::ZERO).unwrap()
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn last(fake: &Fake) -> Option<(usize, u8)> {
        let writes = fake.writes.lock().unwrap();
        writes.last().map(|(_, len, first)| (*len, *first))
    }

    #[test]
    fn placeholder_then_live_then_held_then_placeholder() {
        let (fake, camera) = open(None);
        let events = camera.events();
        let placeholder = 64 * 32 * 3 / 2;
        wait_for("placeholder", || {
            last(&fake).is_some_and(|(len, first)| len == placeholder && first < 60)
        });
        camera.send(white()).unwrap();
        wait_for("frame", || {
            last(&fake).is_some_and(|(_, first)| first == 235)
        });
        wait_for("pause", || camera.status().picture == Picture::Held);
        // Still there, and still being written.
        let before = camera.status().frames_written;
        wait_for("repeats", || camera.status().frames_written > before + 5);
        assert_eq!(last(&fake).unwrap().1, 235);
        camera.clear();
        wait_for("placeholder again", || last(&fake).unwrap().1 < 60);
        let status = camera.status();
        assert_eq!(status.picture, Picture::Placeholder);
        assert_eq!(status.frames_received, 1);
        camera.close();
        let pictures: Vec<_> = events
            .drain()
            .filter_map(|event| match event {
                VcamEvent::Picture(picture) => Some(picture),
                _ => None,
            })
            .collect();
        assert_eq!(
            pictures,
            [Picture::Live, Picture::Held, Picture::Placeholder]
        );
    }

    #[test]
    fn idle_after_brings_the_placeholder_back() {
        let (fake, camera) = open(Some(Duration::from_millis(100)));
        camera.send(white()).unwrap();
        wait_for("frame", || {
            last(&fake).is_some_and(|(_, first)| first == 235)
        });
        wait_for("placeholder", || last(&fake).unwrap().1 < 60);
        camera.send(white()).unwrap();
        wait_for("frame again", || last(&fake).unwrap().1 == 235);
    }

    #[test]
    fn a_producer_in_step_loses_no_frames() {
        // Deliberately right on the deadlines of the camera, which has the same rate.
        let run = || {
            let (_, camera) = open(None);
            let mut pacer = Pacer::new(100, Instant::now());
            for _ in 0..200 {
                pacer.advance(Instant::now());
                std::thread::sleep(pacer.deadline().saturating_duration_since(Instant::now()));
                camera.send(white()).unwrap();
            }
            camera.status().frames_received
        };
        // Generous, because the machine may be busy with other tests. Some machines for tests wake threads so late
        // that the camera and this loop fall out of step, but not each time.
        let tries = if cfg!(target_os = "linux") { 1 } else { 5 };
        let mut received = Vec::new();
        while received.last().is_none_or(|it| *it <= 170) {
            assert!(received.len() < tries, "{received:?}");
            received.push(run());
        }
    }

    #[test]
    fn an_unwatched_camera_rests() {
        let (fake, camera) = open(None);
        let events = camera.events();
        fake.consumers.store(0, Ordering::SeqCst);
        wait_for("event", || {
            events
                .try_iter()
                .any(|event| event == VcamEvent::Consumers(Some(0)))
        });
        fake.writes.lock().unwrap().clear();
        std::thread::sleep(Duration::from_millis(400));
        assert!(fake.writes.lock().unwrap().len() <= 2);
        fake.consumers.store(2, Ordering::SeqCst);
        wait_for("full rate", || fake.writes.lock().unwrap().len() > 10);
        assert_eq!(camera.status().consumers, Some(2));
    }

    #[test]
    fn another_size_is_followed() {
        let (fake, camera) = open(None);
        let events = camera.events();
        fake.width.store(128, Ordering::SeqCst);
        wait_for("new size", || {
            last(&fake).is_some_and(|(len, _)| len == 128 * 48)
        });
        assert_eq!(camera.status().width, 128);
        assert!(
            events
                .drain()
                .any(|event| matches!(event, VcamEvent::Format { width: 128, .. }))
        );
    }

    #[test]
    fn a_camera_that_cannot_keep_up_says_so() {
        let (fake, camera) = open(None);
        // Three and a half frames long, so three are missed every time.
        fake.slow.store(35, Ordering::SeqCst);
        wait_for("skipped frames", || camera.status().frames_skipped >= 6);
        let status = camera.status();
        assert!(status.frames_skipped > status.frames_written, "{status:?}");
    }

    #[test]
    fn a_broken_device_ends_the_camera_with_the_reason() {
        let (fake, camera) = open(None);
        let events = camera.events();
        let sink = camera.sink();
        fake.broken.store(1, Ordering::SeqCst);
        wait_for("failure", || camera.status().failure.is_some());
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)),
            Ok(VcamEvent::Failed("cannot write: unplugged".into()))
        );
        assert!(matches!(sink.send(white()), Err(VcamError::Closed)));
    }

    #[test]
    fn sinks_notice_that_the_camera_closed() {
        let (_, camera) = open(None);
        let sink = camera.sink();
        sink.send(white()).unwrap();
        camera.close();
        assert!(matches!(sink.send(white()), Err(VcamError::Closed)));
    }

    #[test]
    fn the_error_of_opening_comes_back() {
        let result = VirtualCamera::start(VcamConfig::default(), |_| Err(VcamError::Closed));
        assert!(matches!(result.err(), Some(VcamError::Closed)));
    }

    #[test]
    fn impossible_configs_are_refused() {
        for (width, height, fps, name) in [
            (0, 720, 30, "x"),
            (1280, 9000, 30, "x"),
            (1280, 720, 0, "x"),
            (1280, 720, 30, " "),
        ] {
            let config = VcamConfig {
                width,
                height,
                fps,
                name: name.into(),
                ..VcamConfig::default()
            };
            assert!(matches!(
                VirtualCamera::open(config).err(),
                Some(VcamError::BadConfig(_))
            ));
        }
        let config = VcamConfig {
            width: 641,
            ..VcamConfig::default()
        };
        assert_eq!(config.validated().unwrap().width, 640);
    }
}
