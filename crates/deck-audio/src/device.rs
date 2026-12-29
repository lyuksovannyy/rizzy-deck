//! Devices, and the interface every audio system is reached through.

use crate::error::AudioError;
use crate::ring::{RingReader, RingStats, RingWriter};
use deck_core::media::AudioFormat;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Names a device across restarts: the audio host, a colon, and the host's own stable name.
///
/// On Linux that is `pulseaudio:<node name>`, the name `pactl` and PipeWire show, which also finds
/// virtual sinks other programs create; on Windows the endpoint id; on macOS the device UID.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(String);

impl DeviceId {
    /// Wraps an id, such as one made from a node name: `pulseaudio:my_virtual_sink`.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The whole id.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part after the host, such as the PipeWire node name.
    pub fn name(&self) -> &str {
        self.0.split_once(':').map_or(&self.0, |(_, name)| name)
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The device a channel or mix should use.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceSelection {
    /// No device.
    #[default]
    None,
    /// Whatever the system's default is, now and after it changes.
    Default,
    /// What the system's default output plays, now and after it changes. Only for recording, and only
    /// where the system offers it as a [loopback](DeviceInfo::is_loopback) input.
    DefaultLoopback,
    /// This one. While it is unplugged the stream waits for it; no other device takes its place.
    Id(DeviceId),
}

/// Whether a device records or plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Microphones and other sources.
    Input,
    /// Speakers and other sinks.
    Output,
}

/// A device of one direction. Hardware that does both appears twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable name.
    pub id: DeviceId,
    /// Name to show.
    pub name: String,
    /// What it does.
    pub direction: Direction,
    /// Whether it is the system's default for its direction.
    pub is_default: bool,
    /// Whether it records what applications play, as PulseAudio's monitor sources do. On Windows
    /// every output has such an input with the same id, on macOS every one that does not record, and
    /// both have one for all of them, [`DESKTOP_SOUND`](crate::DESKTOP_SOUND).
    pub is_loopback: bool,
    /// The format it runs in, if it told.
    pub format: Option<AudioFormat>,
}

impl DeviceInfo {
    /// Whether this is the sound of other applications in a form to offer to the user, as on Windows
    /// and macOS. The monitors of PulseAudio are not, one for each output of the system and of the
    /// deck, nor are the taps behind the mixer channels on macOS.
    pub fn is_system_sound(&self) -> bool {
        let id = self.id.as_str();
        self.is_loopback
            && (id.starts_with("coreaudio") || id.starts_with("wasapi"))
            && !id.starts_with("coreaudio:rizzy-deck-tap/")
    }
}

/// The devices present at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceList(pub Vec<DeviceInfo>);

impl DeviceList {
    /// Devices of one direction.
    pub fn of(&self, direction: Direction) -> impl Iterator<Item = &DeviceInfo> {
        self.0.iter().filter(move |d| d.direction == direction)
    }

    /// The system's default device.
    pub fn default_device(&self, direction: Direction) -> Option<&DeviceInfo> {
        self.of(direction).find(|device| device.is_default)
    }

    /// A device by id.
    pub fn find(&self, direction: Direction, id: &DeviceId) -> Option<&DeviceInfo> {
        self.of(direction).find(|device| device.id == *id)
    }

    /// The device a selection means right now.
    pub fn resolve(&self, direction: Direction, wanted: &DeviceSelection) -> Option<&DeviceInfo> {
        match wanted {
            DeviceSelection::None => None,
            DeviceSelection::Default => self.default_device(direction),
            DeviceSelection::DefaultLoopback if direction == Direction::Input => {
                self.loopback_of(&self.default_device(Direction::Output)?.id)
            }
            DeviceSelection::DefaultLoopback => None,
            DeviceSelection::Id(id) => self.find(direction, id),
        }
    }

    /// The input that records what an output plays: PulseAudio calls it like the output with
    /// `.monitor` behind it, and elsewhere it has the same id.
    pub fn loopback_of(&self, output: &DeviceId) -> Option<&DeviceInfo> {
        self.of(Direction::Input).find(|device| {
            let id = device.id.as_str();
            device.is_loopback && id.strip_suffix(".monitor").unwrap_or(id) == output.as_str()
        })
    }
}

/// How a stream is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRequest {
    /// The format [`Backend::format`] gave.
    pub format: AudioFormat,
    /// Wanted frames per callback; `None` leaves it to the system.
    pub buffer_frames: Option<u32>,
}

/// An open stream. It runs until this is dropped.
pub struct OpenStream(#[allow(dead_code, reason = "held for its Drop")] Box<dyn Any + Send>);

impl OpenStream {
    /// Wraps whatever keeps the stream alive.
    pub fn new(stream: impl Any + Send) -> Self {
        Self(Box::new(stream))
    }
}

/// An audio system. All methods are called from one normal thread and may block for a few seconds
/// at most.
///
/// [`SystemBackend`](crate::SystemBackend) is the real one; [`NullBackend`] has no devices, and tests
/// bring their own.
pub trait Backend: Send {
    /// The devices present now. Called about once a second, so it should be cheap.
    fn devices(&mut self) -> Result<DeviceList, AudioError>;

    /// Whether a stream on this device may stop calling back while there is nothing to hear, so that
    /// a pause is no sign of trouble.
    fn may_pause(&self, _: &DeviceInfo) -> bool {
        false
    }

    /// Whether an input is known to deliver audio at the moment, as of the last
    /// [listing](Self::devices). A recording of it that may pause has died if it gets nothing all the same.
    fn is_delivering(&self, _: &DeviceId) -> bool {
        false
    }

    /// The format a stream on this device should use.
    fn format(&mut self, id: &DeviceId, direction: Direction) -> Result<AudioFormat, AudioError>;

    /// Starts recording into `sink`.
    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError>;

    /// Starts playing from `feed`.
    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError>;
}

/// An audio system without devices, for headless use.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullBackend;

impl Backend for NullBackend {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        Ok(DeviceList::default())
    }

    fn format(&mut self, id: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
        Err(AudioError::DeviceNotFound(id.clone()))
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        _: StreamRequest,
        _: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        Err(AudioError::DeviceNotFound(id.clone()))
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        _: StreamRequest,
        _: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        Err(AudioError::DeviceNotFound(id.clone()))
    }
}

/// Why a running stream stopped working.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamFault {
    /// The device went away.
    DeviceLost = 1,
    /// The stream must be opened again, for example because the format changed.
    Invalidated = 2,
    /// The system reported some other error.
    Error = 3,
}

/// What a stream's callbacks report, without locks or allocation.
#[derive(Debug, Default)]
pub struct StreamHealth {
    callbacks: AtomicU64,
    xruns: AtomicU64,
    fault: AtomicU8,
    thread: AtomicI64,
    /// What the system said when the thread of the callbacks could not raise itself.
    low_priority: AtomicI32,
    /// Whether it is normal that no audio comes for a while.
    pausing: AtomicBool,
    /// Whether the system has yet to say that the stream exists.
    opening: AtomicBool,
    /// Why it never came to exist.
    refusal: OnceLock<String>,
}

impl StreamHealth {
    /// The device lost audio because a callback came too late.
    pub fn report_xrun(&self) {
        self.xruns.fetch_add(1, Ordering::Relaxed);
    }

    /// The stream is broken; the engine closes it and opens it again.
    pub fn report_fault(&self, fault: StreamFault) {
        self.fault.store(fault as u8, Ordering::Release);
    }

    /// The device delivers nothing while there is nothing to record, so silence is no sign of a
    /// stream that has died.
    pub fn set_pausing(&self) {
        self.pausing.store(true, Ordering::Relaxed);
    }

    /// The stream was asked for, and the answer is still to come: [`Self::set_open`] or
    /// [`Self::refuse`]. Until then it does not count as running. To be called before the stream is
    /// handed over.
    pub fn set_opening(&self) {
        self.opening.store(true, Ordering::Release);
    }

    /// The system has opened the stream.
    pub fn set_open(&self) {
        self.opening.store(false, Ordering::Release);
    }

    /// The system did not open the stream, for this reason. Not for a stream that runs: it allocates.
    pub fn refuse(&self, reason: &AudioError) {
        let _ = self.refusal.set(reason.to_string());
        self.report_fault(StreamFault::Error);
    }

    pub(crate) fn is_opening(&self) -> bool {
        self.opening.load(Ordering::Acquire)
    }

    pub(crate) fn refusal(&self) -> Option<&str> {
        self.refusal.get().map(String::as_str)
    }

    pub(crate) fn may_pause(&self) -> bool {
        self.pausing.load(Ordering::Relaxed)
    }

    pub(crate) fn fault(&self) -> Option<StreamFault> {
        match self.fault.load(Ordering::Acquire) {
            0 => None,
            1 => Some(StreamFault::DeviceLost),
            2 => Some(StreamFault::Invalidated),
            _ => Some(StreamFault::Error),
        }
    }

    pub(crate) fn callbacks(&self) -> u64 {
        self.callbacks.load(Ordering::Relaxed)
    }

    pub(crate) fn xruns(&self) -> u64 {
        self.xruns.load(Ordering::Relaxed)
    }

    /// The thread of the callbacks could not raise itself; the code is not zero. Real-time safe.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn report_low_priority(&self, code: i32) {
        self.low_priority.store(code, Ordering::Relaxed);
    }

    /// The code of [`Self::report_low_priority`], once.
    pub(crate) fn take_low_priority(&self) -> Option<i32> {
        match self.low_priority.load(Ordering::Relaxed) {
            0 => None,
            _ => Some(self.low_priority.swap(0, Ordering::Relaxed)),
        }
    }

    /// The thread the callbacks run on, or zero before the first one or where that is not known.
    pub(crate) fn thread(&self) -> i64 {
        self.thread.load(Ordering::Relaxed)
    }

    fn called(&self) {
        if self.callbacks.fetch_add(1, Ordering::Relaxed) == 0 {
            self.thread
                .store(crate::priority::thread_id(), Ordering::Relaxed);
        }
    }
}

/// Where a recording stream delivers its audio. Real-time safe.
pub struct CaptureSink {
    writer: RingWriter,
    health: Arc<StreamHealth>,
}

impl CaptureSink {
    pub(crate) fn new(writer: RingWriter) -> Self {
        Self {
            writer,
            health: Arc::default(),
        }
    }

    /// Takes one callback's interleaved samples, of which the first was captured `latency` before
    /// `now`. That is what cpal and the systems below it report, and it includes the time the
    /// samples themselves took.
    pub fn write<T: Copy>(
        &mut self,
        samples: &[T],
        now: Duration,
        latency: Duration,
        convert: impl Fn(T) -> f32,
    ) {
        self.health.called();
        // The ring accounts for waiting until a delivery is complete, so only what comes on top of
        // that belongs to the device.
        let format = self.writer.format();
        let length = format.duration_of(samples.len() / usize::from(format.channels));
        store_latency(self.writer.stats(), latency.saturating_sub(length));
        self.writer.write_or_drop(samples, now, convert);
    }

    /// Where the stream reports trouble.
    pub fn health(&self) -> &Arc<StreamHealth> {
        &self.health
    }
}

/// Where a playing stream gets its audio. Real-time safe.
pub struct PlaybackFeed {
    reader: RingReader,
    health: Arc<StreamHealth>,
}

impl PlaybackFeed {
    pub(crate) fn new(reader: RingReader) -> Self {
        Self {
            reader,
            health: Arc::default(),
        }
    }

    /// Fills one callback's interleaved samples, of which the first is heard `latency` after `now`.
    pub fn fill(&mut self, samples: &mut [f32], now: Duration, latency: Duration) {
        self.health.called();
        store_latency(self.reader.stats(), latency);
        self.reader.read(samples, now);
    }

    /// Lets the device pause until there is sound, after which [`Self::wake`] must be called; false if
    /// there is sound already.
    #[cfg(target_os = "linux")]
    pub(crate) fn sleep(&mut self) -> bool {
        self.reader.sleep()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn wake(&mut self) {
        self.reader.wake();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn stats(&self) -> &Arc<RingStats> {
        self.reader.stats()
    }

    /// Where the stream reports trouble.
    pub fn health(&self) -> &Arc<StreamHealth> {
        &self.health
    }
}

/// Smooths the device delay a callback reports; one odd timestamp should not move a recording.
fn store_latency(stats: &RingStats, latency: Duration) {
    let new = latency.as_micros().min(5_000_000) as u32;
    let old = stats.device_latency_us.load(Ordering::Relaxed);
    // Zero is what systems report before they have measured, so it is no basis for smoothing.
    let next = if old == 0 {
        new
    } else {
        ((u64::from(old) * 31 + u64::from(new)) / 32) as u32
    };
    stats.device_latency_us.store(next, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, direction: Direction, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: DeviceId::new(id),
            name: id.into(),
            direction,
            is_default,
            is_loopback: false,
            format: None,
        }
    }

    #[test]
    fn selections_resolve_per_direction() {
        let list = DeviceList(vec![
            device("a:duplex", Direction::Input, false),
            device("a:duplex", Direction::Output, true),
            device("a:mic", Direction::Input, true),
        ]);
        let resolve = |direction, selection: DeviceSelection| {
            list.resolve(direction, &selection)
                .map(|d| d.id.name().to_owned())
        };
        let duplex = DeviceSelection::Id(DeviceId::new("a:duplex"));
        assert_eq!(resolve(Direction::Input, DeviceSelection::None), None);
        assert_eq!(
            resolve(Direction::Input, DeviceSelection::Default).unwrap(),
            "mic"
        );
        assert_eq!(
            resolve(Direction::Output, DeviceSelection::Default).unwrap(),
            "duplex"
        );
        assert_eq!(resolve(Direction::Input, duplex).unwrap(), "duplex");
        let mic = DeviceSelection::Id(DeviceId::new("a:mic"));
        assert_eq!(resolve(Direction::Output, mic), None);
    }

    #[test]
    fn the_loopback_of_the_default_output_is_followed() {
        let loopback = |id: &str| DeviceInfo {
            is_loopback: true,
            ..device(id, Direction::Input, false)
        };
        let list = |default: &str| {
            DeviceList(vec![
                device("pulseaudio:a", Direction::Output, default == "a"),
                device("wasapi:b", Direction::Output, default == "b"),
                device("wasapi:b", Direction::Input, true),
                loopback("wasapi:b"),
                loopback("pulseaudio:a.monitor"),
            ])
        };
        let find = |default: &str, direction| {
            let list = list(default);
            let found = list.resolve(direction, &DeviceSelection::DefaultLoopback);
            found.map(|device| (device.id.to_string(), device.is_loopback))
        };
        let input = Direction::Input;
        assert_eq!(
            find("a", input),
            Some(("pulseaudio:a.monitor".into(), true))
        );
        assert_eq!(find("b", input), Some(("wasapi:b".into(), true)));
        assert_eq!(find("none", input), None);
        assert_eq!(find("a", Direction::Output), None);
    }

    #[test]
    fn ids_keep_colons_of_the_host_part() {
        assert_eq!(
            DeviceId::new("alsa:hw:CARD=0,DEV=0").name(),
            "hw:CARD=0,DEV=0"
        );
        assert_eq!(DeviceId::new("plain").name(), "plain");
    }

    #[test]
    fn the_sound_of_applications_is_offered_where_it_makes_sense() {
        let offered = |id| {
            let mut device = device(id, Direction::Input, false);
            device.is_loopback = true;
            device.is_system_sound()
        };
        assert!(offered(crate::DESKTOP_SOUND));
        assert!(offered("coreaudio-tap:system"));
        assert!(offered("coreaudio:BuiltInSpeakerDevice"));
        assert!(!offered(
            "coreaudio:rizzy-deck-tap/7/rizzy_deck.channel.music"
        ));
        assert!(offered("wasapi:{0.0.0.00000000}.{speakers}"));
        assert!(!offered("pulseaudio:speakers.monitor"));
        assert!(!device("coreaudio:mic", Direction::Input, true).is_system_sound());
    }

    #[test]
    fn the_device_delay_is_smoothed() {
        let stats = RingStats::default();
        store_latency(&stats, Duration::ZERO);
        store_latency(&stats, Duration::from_millis(10));
        assert_eq!(stats.device_latency_us.load(Ordering::Relaxed), 10_000);
        store_latency(&stats, Duration::from_millis(42));
        assert_eq!(stats.device_latency_us.load(Ordering::Relaxed), 11_000);
    }
}
