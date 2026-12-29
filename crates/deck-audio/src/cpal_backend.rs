//! The system's audio devices, through cpal.
//!
//! - **Linux**: ALSA, only used while no sound server answers; see `pulse`. It has only been
//!   compiled.
//! - **Windows**: WASAPI in shared mode. What the computer plays is recorded by the module `loopback`
//!   and not through cpal. Compiled for this OS, not run on it yet.
//! - **macOS**: Core Audio. The microphone needs the user's consent, which is asked for before one is
//!   opened. Outputs can be recorded from macOS 14.6 on, without what this process plays. Not run on
//!   this OS yet.
//!
//! Every call into the audio system runs on a short-lived thread with a deadline, because a hung
//! server would otherwise hang the engine with it. A call that misses the deadline is left behind;
//! it ends by itself when the server answers or goes away.
//! As long as such an attempt is waiting, the same one is not made again, so a device that never
//! answers costs one thread per buffer size and not one more with every retry.

use crate::device::{
    Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, Direction, OpenStream, PlaybackFeed,
    StreamFault, StreamHealth, StreamRequest,
};
use crate::error::AudioError;
#[cfg(target_os = "windows")]
use crate::loopback::{Source, windows as loopback};
use crate::priority::CallbackThread;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    SupportedBufferSize, SupportedStreamConfig,
};
use deck_core::media::{AudioFormat, MediaClock};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// How long listing devices may take.
const LIST_TIMEOUT: Duration = Duration::from_secs(3);
/// How long opening a stream may take, its first audio included.
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// Frames converted at a time for devices that do not take floats. Longer callbacks take several
/// rounds.
const CONVERT_FRAMES: usize = 8_192;
/// Looks at the devices before a fallback host is given up for the preferred one.
const HOST_RETRY: u32 = 5;
/// The id of the input that hears every application, on macOS. See [`DESKTOP_SOUND`](crate::DESKTOP_SOUND).
pub(crate) const SYSTEM_SOUND: &str = "coreaudio-tap:system";

/// The devices of the operating system.
#[derive(Default)]
pub struct CpalBackend {
    host: Option<cpal::Host>,
    /// Formats of devices whose host is slow to tell.
    formats: HashMap<(DeviceId, Direction), Option<AudioFormat>>,
    lookups: u32,
    attempts: Attempts,
    #[cfg(target_os = "windows")]
    programs: crate::loopback::windows::Programs,
    #[cfg(target_os = "macos")]
    loopbacks: crate::core_audio::Loopbacks,
}

impl CpalBackend {
    /// Connects to nothing yet.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Backend for CpalBackend {
    fn devices(&mut self) -> Result<DeviceList, AudioError> {
        self.lookups = self.lookups.wrapping_add(1);
        if self.lookups.is_multiple_of(HOST_RETRY) && self.host.as_ref().is_some_and(is_fallback) {
            self.host = None;
        }
        let host = self.host.take();
        let mut formats = std::mem::take(&mut self.formats);
        let (host, formats, devices) = bounded(LIST_TIMEOUT, "listing devices", move || {
            let host = host.unwrap_or_else(cpal::default_host);
            let devices = list(&host, &mut formats);
            (host, formats, devices)
        })?;
        self.formats = formats;
        #[cfg(target_os = "windows")]
        let devices = devices.and_then(|devices| self.with_loopbacks(devices));
        // After an error the connection may be dead, so the next look makes a new one.
        if let Ok(devices) = &devices {
            self.host = Some(host);
            self.attempts.keep_present(devices);
            #[cfg(target_os = "macos")]
            self.loopbacks.remember(devices);
        }
        devices
    }

    fn may_pause(&self, device: &DeviceInfo) -> bool {
        // Core Audio starts the device of a tap when an application plays.
        cfg!(target_os = "macos") && device.is_loopback
    }

    fn format(&mut self, id: &DeviceId, direction: Direction) -> Result<AudioFormat, AudioError> {
        #[cfg(target_os = "macos")]
        let id = &match direction {
            Direction::Input => self.loopbacks.prepare(id)?,
            Direction::Output => id.clone(),
        };
        let id = id.clone();
        bounded(LIST_TIMEOUT, "asking for a device's format", move || {
            #[cfg(target_os = "windows")]
            if direction == Direction::Input
                && let Some(source) = Source::of(id.as_str())
            {
                return loopback::format(&source);
            }
            let config = stream_config(&find_new(&id, direction)?, direction)?;
            Ok(AudioFormat::new(config.sample_rate(), config.channels()))
        })?
    }

    fn open_input(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        sink: CaptureSink,
    ) -> Result<OpenStream, AudioError> {
        #[cfg(target_os = "windows")]
        if let Some(source) = Source::of(id.as_str()) {
            let attempt = (id.clone(), Direction::Input, request.buffer_frames);
            return self.attempts.run(attempt, OPEN_TIMEOUT, move || {
                loopback::open(source, request, sink)
            })?;
        }
        #[cfg(target_os = "macos")]
        let (id, tap) = (&self.loopbacks.prepare(id)?, self.loopbacks.take(id));
        let stream = open(
            &mut self.attempts,
            id,
            Direction::Input,
            request,
            move |device, config, format| build_input(device, config, format, sink),
        )?;
        // Fields and tuples are dropped in their order: the reader goes first.
        #[cfg(target_os = "macos")]
        let stream = OpenStream::new((stream, tap));
        Ok(stream)
    }

    fn open_output(
        &mut self,
        id: &DeviceId,
        request: StreamRequest,
        feed: PlaybackFeed,
    ) -> Result<OpenStream, AudioError> {
        open(
            &mut self.attempts,
            id,
            Direction::Output,
            request,
            move |device, config, format| build_output(device, config, format, feed),
        )
    }
}

#[cfg(target_os = "windows")]
impl CpalBackend {
    /// Adds the inputs that record what the computer plays.
    fn with_loopbacks(&mut self, mut devices: DeviceList) -> Result<DeviceList, AudioError> {
        let outputs: Vec<DeviceInfo> = devices.of(Direction::Output).cloned().collect();
        let mut programs = std::mem::take(&mut self.programs);
        let (programs, inputs) = bounded(LIST_TIMEOUT, "listing applications", move || {
            let inputs = loopback::devices(&outputs, &mut programs);
            (programs, inputs)
        })?;
        self.programs = programs;
        devices.0.extend(inputs);
        Ok(devices)
    }
}

/// Runs `job` on a thread of its own and waits for it no longer than `limit`.
fn bounded<T: Send + 'static>(
    limit: Duration,
    doing: &'static str,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, AudioError> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("audio-system".into())
        .spawn(move || {
            // Without a receiver the result, such as a stream that opened too late, is dropped here.
            let _ = tx.send(job());
        })?;
    rx.recv_timeout(limit).map_err(|error| match error {
        std::sync::mpsc::RecvTimeoutError::Timeout => AudioError::Timeout(doing),
        std::sync::mpsc::RecvTimeoutError::Disconnected => {
            AudioError::Backend(format!("a panic while {doing}"))
        }
    })
}

/// An attempt to open a stream: the device and the wanted buffer size.
type Attempt = (DeviceId, Direction, Option<u32>);

/// The attempts to open a stream that missed their deadline and are still waiting.
#[derive(Default)]
struct Attempts(HashMap<Attempt, Weak<()>>);

impl Attempts {
    /// Like [`bounded`], but fails at once while the same attempt is still waiting.
    fn run<T: Send + 'static>(
        &mut self,
        attempt: Attempt,
        limit: Duration,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, AudioError> {
        const DOING: &str = "opening a stream";
        self.0.retain(|_, waiting| waiting.strong_count() > 0);
        if self.0.contains_key(&attempt) {
            return Err(AudioError::Timeout(DOING));
        }
        let token = Arc::new(());
        let waiting = Arc::downgrade(&token);
        let result = bounded(limit, DOING, move || {
            let _token = token;
            job()
        });
        if matches!(result, Err(AudioError::Timeout(_))) {
            self.0.insert(attempt, waiting);
        }
        result
    }

    /// Forgets devices that are gone. Their attempts may never end, and once they are plugged in
    /// again they deserve another one.
    fn keep_present(&mut self, devices: &DeviceList) {
        self.0
            .retain(|(id, direction, _), _| devices.find(*direction, id).is_some());
    }
}

/// Whether a better host than this one may turn up.
fn is_fallback(host: &cpal::Host) -> bool {
    cfg!(target_os = "linux") && host.id().to_string().eq_ignore_ascii_case("alsa")
}

fn list(
    host: &cpal::Host,
    formats: &mut HashMap<(DeviceId, Direction), Option<AudioFormat>>,
) -> Result<DeviceList, AudioError> {
    let alsa = is_fallback(host);
    let id_of = |device: Option<cpal::Device>| device.and_then(|device| device.id().ok());
    let defaults = [
        (Direction::Input, id_of(host.default_input_device())),
        (Direction::Output, id_of(host.default_output_device())),
    ];
    let mut list = Vec::new();
    for device in host.devices().map_err(convert_error)? {
        // A device can vanish between being listed and being asked.
        let (Ok(cpal_id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        if alsa && !is_useful_alsa(cpal_id.id()) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if crate::core_audio::is_internal(cpal_id.id()) {
            continue;
        }
        for (direction, default) in &defaults {
            let direction = *direction;
            let fits = match direction {
                Direction::Input => description.supports_input(),
                Direction::Output => description.supports_output(),
            };
            if !fits {
                continue;
            }
            let id = DeviceId::new(cpal_id.to_string());
            // Asking an ALSA device means opening it, which disturbs whoever uses it. The answer of
            // the PulseAudio host is part of the listing, and elsewhere it is worth remembering.
            let ask = || {
                let config = stream_config(&device, direction).ok()?;
                Some(AudioFormat::new(config.sample_rate(), config.channels()))
            };
            let format = if alsa {
                None
            } else if cfg!(target_os = "linux") {
                ask()
            } else {
                *formats.entry((id.clone(), direction)).or_insert_with(ask)
            };
            list.push(DeviceInfo {
                name: description.name().to_owned(),
                is_default: default.as_ref() == Some(&cpal_id),
                is_loopback: is_loopback(&id, direction),
                id,
                direction,
                format,
            });
        }
    }
    #[cfg(target_os = "macos")]
    add_loopbacks(&mut list);
    formats.retain(|(id, direction), _| {
        list.iter()
            .any(|d| d.id == *id && d.direction == *direction)
    });
    Ok(DeviceList(list))
}

/// Whether the system lists this device to record what applications play.
fn is_loopback(id: &DeviceId, direction: Direction) -> bool {
    #[cfg(target_os = "macos")]
    if direction == Direction::Input && deck_macos::tap::is_tap(id.name()) {
        return true;
    }
    direction == Direction::Input && cfg!(target_os = "linux") && id.as_str().ends_with(".monitor")
}

/// Lists every device that only plays as an input that hears it, and one input that hears them all.
/// A device that also records can only be heard through the latter: its own input has its id.
#[cfg(any(target_os = "macos", test))]
fn add_loopbacks(list: &mut Vec<DeviceInfo>) {
    let of = |direction: Direction| {
        let devices = list.iter().filter(move |d| d.direction == direction);
        devices.map(|d| d.id.clone()).collect::<Vec<_>>()
    };
    let (inputs, outputs) = (of(Direction::Input), of(Direction::Output));
    if outputs.is_empty() {
        return;
    }
    let mut heard: Vec<DeviceInfo> = list
        .iter()
        .filter(|d| d.direction == Direction::Output && !inputs.contains(&d.id))
        .map(|device| DeviceInfo {
            name: format!("Sound of {}", device.name),
            direction: Direction::Input,
            is_default: false,
            is_loopback: true,
            ..device.clone()
        })
        .collect();
    heard.insert(
        0,
        DeviceInfo {
            id: DeviceId::new(SYSTEM_SOUND),
            name: "System sound".into(),
            direction: Direction::Input,
            is_default: false,
            is_loopback: true,
            format: None,
        },
    );
    list.append(&mut heard);
}

/// ALSA lists dozens of plugins per card. Kept are the ones that convert formats and share the card,
/// and of those the names that do not depend on the order cards were found in.
fn is_useful_alsa(name: &str) -> bool {
    if matches!(name, "default" | "pipewire" | "pulse") {
        return true;
    }
    let Some(card) = name
        .strip_prefix("plughw:CARD=")
        .or_else(|| name.strip_prefix("sysdefault:CARD="))
    else {
        return false;
    };
    !card.starts_with(|c: char| c.is_ascii_digit())
}

/// Finds a device through a connection of its own, so that each stream has its own callback thread.
fn find(id: &DeviceId, direction: Direction) -> Result<cpal::Device, AudioError> {
    let missing = || AudioError::DeviceNotFound(id.clone());
    let cpal_id = cpal::DeviceId::from_str(id.as_str()).map_err(|_| missing())?;
    let host = cpal::host_from_id(cpal_id.host()).map_err(convert_error)?;
    let mut devices = host.devices().map_err(convert_error)?;
    devices
        .find(|device| {
            device.id().is_ok_and(|other| other == cpal_id)
                && device
                    .description()
                    .is_ok_and(|description| match direction {
                        Direction::Input => description.supports_input(),
                        Direction::Output => description.supports_output(),
                    })
        })
        .ok_or_else(missing)
}

/// Like [`find`], but gives a device that was made a moment ago the time to appear.
fn find_new(id: &DeviceId, direction: Direction) -> Result<cpal::Device, AudioError> {
    #[cfg(target_os = "macos")]
    if deck_macos::tap::is_tap(id.name()) {
        for _ in 0..20 {
            match find(id, direction) {
                Err(AudioError::DeviceNotFound(_)) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                found => return found,
            }
        }
    }
    find(id, direction)
}

/// The device's own format, with float samples if it takes them.
fn stream_config(
    device: &cpal::Device,
    direction: Direction,
) -> Result<SupportedStreamConfig, AudioError> {
    let default = match direction {
        Direction::Input => device.default_input_config(),
        Direction::Output => device.default_output_config(),
    }
    .map_err(convert_error)?;
    if default.sample_format() == SampleFormat::F32 {
        return Ok(default);
    }
    let ranges: Vec<_> = match direction {
        Direction::Input => device.supported_input_configs().map(Iterator::collect),
        Direction::Output => device.supported_output_configs().map(Iterator::collect),
    }
    .unwrap_or_default();
    let float = ranges
        .into_iter()
        .filter(|range: &cpal::SupportedStreamConfigRange| {
            range.sample_format() == SampleFormat::F32 && range.channels() == default.channels()
        })
        .find_map(|range| range.try_with_sample_rate(default.sample_rate()));
    Ok(float.unwrap_or(default))
}

fn open(
    attempts: &mut Attempts,
    id: &DeviceId,
    direction: Direction,
    request: StreamRequest,
    build: impl FnOnce(&cpal::Device, StreamConfig, SampleFormat) -> Result<cpal::Stream, AudioError>
    + Send
    + 'static,
) -> Result<OpenStream, AudioError> {
    let attempt = (id.clone(), direction, request.buffer_frames);
    let id = id.clone();
    let stream = attempts.run(attempt, OPEN_TIMEOUT, move || {
        let device = find_new(&id, direction)?;
        let supported = stream_config(&device, direction)?;
        let format = AudioFormat::new(supported.sample_rate(), supported.channels());
        if format != request.format {
            // It changed since it was asked; the next attempt will know.
            return Err(AudioError::UnsupportedFormat(format!(
                "the device switched to {} Hz with {} channels",
                format.sample_rate, format.channels
            )));
        }
        let mut config = supported.config();
        config.buffer_size = match (request.buffer_frames, supported.buffer_size()) {
            (Some(frames), SupportedBufferSize::Range { min, max }) if min <= max => {
                BufferSize::Fixed(frames.clamp(*min, *max))
            }
            _ => BufferSize::Default,
        };
        let stream = build(&device, config, supported.sample_format())?;
        stream.play().map_err(convert_error)?;
        Ok(stream)
    })??;
    Ok(OpenStream::new(ClosingStream(Some(stream))))
}

/// Closing a stream waits for its threads, which a hung server can hold up.
struct ClosingStream(Option<cpal::Stream>);

impl Drop for ClosingStream {
    fn drop(&mut self) {
        if let Some(stream) = self.0.take()
            && let Err(error) = bounded(CLOSE_TIMEOUT, "closing a stream", move || drop(stream))
        {
            log::warn!("{error}");
        }
    }
}

/// Calls a generic function with the type behind a [`SampleFormat`].
macro_rules! with_sample_type {
    ($format:expr, $function:ident ( $($argument:expr),* )) => {
        match $format {
            SampleFormat::F32 => $function::<f32>($($argument),*),
            SampleFormat::F64 => $function::<f64>($($argument),*),
            SampleFormat::I8 => $function::<i8>($($argument),*),
            SampleFormat::I16 => $function::<i16>($($argument),*),
            SampleFormat::I24 => $function::<cpal::I24>($($argument),*),
            SampleFormat::I32 => $function::<i32>($($argument),*),
            SampleFormat::I64 => $function::<i64>($($argument),*),
            SampleFormat::U8 => $function::<u8>($($argument),*),
            SampleFormat::U16 => $function::<u16>($($argument),*),
            SampleFormat::U24 => $function::<cpal::U24>($($argument),*),
            SampleFormat::U32 => $function::<u32>($($argument),*),
            SampleFormat::U64 => $function::<u64>($($argument),*),
            other => Err(AudioError::UnsupportedFormat(format!("{other} samples"))),
        }
    };
}

fn build_input(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    sink: CaptureSink,
) -> Result<cpal::Stream, AudioError> {
    with_sample_type!(format, typed_input(device, config, sink))
}

fn typed_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut sink: CaptureSink,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let on_error = error_callback(sink.health());
    let mut thread = CallbackThread::default();
    device
        .build_input_stream(
            config,
            move |samples: &[T], info: &cpal::InputCallbackInfo| {
                thread.raise(sink.health());
                let time = info.timestamp();
                let latency = time.callback.duration_since(time.capture);
                sink.write(samples, MediaClock::now(), latency, f32::from_sample_);
            },
            on_error,
            None,
        )
        .map_err(convert_error)
}

fn build_output(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    feed: PlaybackFeed,
) -> Result<cpal::Stream, AudioError> {
    if format == SampleFormat::F32 {
        return float_output(device, config, feed);
    }
    with_sample_type!(format, converted_output(device, config, feed))
}

fn float_output(
    device: &cpal::Device,
    config: StreamConfig,
    mut feed: PlaybackFeed,
) -> Result<cpal::Stream, AudioError> {
    let on_error = error_callback(feed.health());
    let mut thread = CallbackThread::default();
    device
        .build_output_stream(
            config,
            move |samples: &mut [f32], info: &cpal::OutputCallbackInfo| {
                thread.raise(feed.health());
                let time = info.timestamp();
                let latency = time.playback.duration_since(time.callback);
                feed.fill(samples, MediaClock::now(), latency);
            },
            on_error,
            None,
        )
        .map_err(convert_error)
}

fn converted_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut feed: PlaybackFeed,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + FromSample<f32>,
{
    let on_error = error_callback(feed.health());
    let mut thread = CallbackThread::default();
    let mut floats = vec![0.0f32; CONVERT_FRAMES * usize::from(config.channels)];
    device
        .build_output_stream(
            config,
            move |samples: &mut [T], info: &cpal::OutputCallbackInfo| {
                thread.raise(feed.health());
                let time = info.timestamp();
                let latency = time.playback.duration_since(time.callback);
                let now = MediaClock::now();
                for part in samples.chunks_mut(floats.len()) {
                    let floats = &mut floats[..part.len()];
                    feed.fill(floats, now, latency);
                    for (out, sample) in part.iter_mut().zip(floats) {
                        *out = T::from_sample_(*sample);
                    }
                }
            },
            on_error,
            None,
        )
        .map_err(convert_error)
}

/// May be called on the audio thread, so it only sets flags.
fn error_callback(health: &Arc<StreamHealth>) -> impl FnMut(cpal::Error) + Send + 'static {
    let health = health.clone();
    move |error| match error.kind() {
        ErrorKind::Xrun => health.report_xrun(),
        // Audio goes on after these.
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
        ErrorKind::DeviceNotAvailable => health.report_fault(StreamFault::DeviceLost),
        ErrorKind::StreamInvalidated => health.report_fault(StreamFault::Invalidated),
        _ => health.report_fault(StreamFault::Error),
    }
}

fn convert_error(error: cpal::Error) -> AudioError {
    match error.kind() {
        ErrorKind::PermissionDenied => AudioError::PermissionDenied {
            hint: if cfg!(target_os = "macos") {
                "allow it in System Settings, Privacy & Security, Microphone"
            } else if cfg!(target_os = "windows") {
                "allow desktop apps in Settings, Privacy & security, Microphone"
            } else {
                "the user may need to be in the audio group"
            }
            .into(),
        },
        ErrorKind::HostUnavailable => AudioError::HostUnavailable(error.to_string()),
        ErrorKind::DeviceBusy => AudioError::DeviceBusy,
        ErrorKind::UnsupportedConfig => AudioError::UnsupportedFormat(error.to_string()),
        _ => AudioError::Backend(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alsa_plugins_are_reduced_to_the_useful_ones() {
        for keep in [
            "default",
            "pipewire",
            "plughw:CARD=PCH,DEV=0",
            "sysdefault:CARD=MK2",
        ] {
            assert!(is_useful_alsa(keep), "{keep}");
        }
        for drop in [
            "null",
            "hw:CARD=PCH,DEV=0",
            "plughw:CARD=0,DEV=0",
            "surround51:CARD=PCH,DEV=0",
            "dmix:CARD=PCH,DEV=0",
        ] {
            assert!(!is_useful_alsa(drop), "{drop}");
        }
    }

    #[test]
    fn a_call_that_hangs_is_given_up() {
        let slow = bounded(Duration::from_millis(20), "testing", || {
            std::thread::sleep(Duration::from_millis(300));
        });
        assert!(matches!(slow, Err(AudioError::Timeout("testing"))));
        assert_eq!(bounded(Duration::from_secs(5), "testing", || 7).unwrap(), 7);
        let panicked = bounded(Duration::from_secs(5), "testing", || -> u8 {
            panic!("expected by this test")
        });
        assert!(matches!(panicked, Err(AudioError::Backend(_))));
    }

    #[test]
    fn an_attempt_that_never_ends_is_not_repeated() {
        let id = DeviceId::new("pulseaudio:silent");
        let started = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let limit = Duration::from_millis(20);
        let mut attempts = Attempts::default();
        let open = |attempts: &mut Attempts, frames| {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let started = started.clone();
            let result = attempts.run((id.clone(), Direction::Input, frames), limit, move || {
                started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = wait.recv();
            });
            assert!(matches!(result, Err(AudioError::Timeout(_))));
            release
        };
        let first = open(&mut attempts, Some(480));
        for _ in 0..10 {
            open(&mut attempts, Some(480));
        }
        let second = open(&mut attempts, Some(1_920));
        let count = || started.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(count(), 2, "one per buffer size");

        // Audio arrives at last, so the thread ends and the next attempt is real.
        drop(first);
        while attempts.0.values().filter(|w| w.strong_count() > 0).count() > 1 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let third = open(&mut attempts, Some(480));
        assert_eq!(count(), 3);

        // A device that was unplugged gets a new chance.
        attempts.keep_present(&DeviceList::default());
        let fourth = open(&mut attempts, Some(480));
        assert_eq!(count(), 4);
        drop((second, third, fourth));
    }

    #[test]
    fn errors_become_flags() {
        let health = Arc::<StreamHealth>::default();
        let mut on_error = error_callback(&health);
        on_error(cpal::Error::new(ErrorKind::Xrun));
        on_error(cpal::Error::new(ErrorKind::RealtimeDenied));
        assert_eq!((health.xruns(), health.fault()), (1, None));
        on_error(cpal::Error::new(ErrorKind::DeviceNotAvailable));
        assert_eq!(health.fault(), Some(StreamFault::DeviceLost));
    }

    #[test]
    fn outputs_can_be_heard_on_macos() {
        let device = |id: &str, direction| DeviceInfo {
            id: DeviceId::new(id),
            name: id.into(),
            direction,
            is_default: true,
            is_loopback: false,
            format: Some(AudioFormat::STEREO_48K),
        };
        let mut list = vec![
            device("coreaudio:mic", Direction::Input),
            device("coreaudio:speakers", Direction::Output),
            device("coreaudio:headset", Direction::Input),
            device("coreaudio:headset", Direction::Output),
        ];
        add_loopbacks(&mut list);
        let list = DeviceList(list);
        let loopbacks: Vec<_> = list
            .of(Direction::Input)
            .filter(|d| d.is_loopback)
            .collect();
        let ids: Vec<_> = loopbacks.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, [SYSTEM_SOUND, "coreaudio:speakers"]);
        assert!(loopbacks.iter().all(|d| !d.is_default));
        let speakers = DeviceId::new("coreaudio:speakers");
        assert!(list.find(Direction::Input, &speakers).unwrap().is_loopback);
        assert!(!list.find(Direction::Output, &speakers).unwrap().is_loopback);

        let mut nothing = Vec::new();
        add_loopbacks(&mut nothing);
        assert!(
            nothing.is_empty(),
            "nothing plays, so there is nothing to hear"
        );
    }

    #[test]
    fn ids_of_other_systems_are_devices_that_are_missing() {
        let id = DeviceId::new("made-up:thing");
        assert!(matches!(
            CpalBackend::new().format(&id, Direction::Input),
            Err(AudioError::DeviceNotFound(_))
        ));
    }
}
