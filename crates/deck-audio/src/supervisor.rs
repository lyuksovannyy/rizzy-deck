//! The device thread: watches devices and keeps the wanted streams open.
//!
//! It compares what the mixer asks for with what is open and closes the difference, again and
//! again. Every reason a stream can end, be it unplugging, a new default device, an error or a
//! stream that silently stops calling back, leads to the same place: the stream is closed and, once
//! the device can be found, opened again.

use crate::device::{
    Backend, CaptureSink, DeviceId, DeviceInfo, DeviceList, DeviceSelection, Direction, OpenStream,
    PlaybackFeed, StreamFault, StreamHealth, StreamRequest,
};
use crate::engine::EngineConfig;
use crate::error::AudioError;
use crate::handle::{AudioEvent, Endpoint, MeterPoint, Shared, StreamEnd, StreamState, Wanted};
use crate::priority::{Promoter, Promotion};
use crate::ring::{Pace, RingSpec, RingStats, ring};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// First wait after a failure; doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(15);
/// When to ask again for a higher priority of a thread. The service that grants it counts requests.
pub(crate) const PROMOTE_AGAIN: Duration = Duration::from_secs(30);
/// A stream without a callback for this long is dead, whatever the system says.
const STALL: Duration = Duration::from_secs(3);
/// How long a stream must run before its failures are forgotten.
const STABLE: Duration = Duration::from_secs(5);
const CLIP_INTERVAL: Duration = Duration::from_millis(500);
/// How long an input stays open after nobody needs it any more. Longer than a pause between two uses
/// of a push-to-talk program.
const LINGER: Duration = Duration::from_secs(10);
/// For how long a device that was just asked for is looked for more often, and how often. It may have
/// been made a moment ago.
const EAGER: Duration = Duration::from_secs(5);
const EAGER_POLL: Duration = Duration::from_millis(200);

/// Buffer sizes tried one after the other, as multiples of the configured one, should a device
/// deliver nothing with the first.
const BUFFER_STEPS: [Option<u32>; 4] = [Some(1), Some(4), Some(16), None];

struct Running {
    device: DeviceId,
    may_pause: bool,
    _stream: OpenStream,
    health: Arc<StreamHealth>,
    stats: Arc<RingStats>,
    since: Instant,
    callbacks: u64,
    progress: Instant,
    /// What to tell once the system has opened the stream; `None` when that is done.
    opening: Option<StreamState>,
    /// Whether nothing was expected of it in the last round.
    rested: bool,
    /// When the thread is raised in priority; `None` once that is settled.
    promote_at: Option<Instant>,
    seen_xruns: u64,
}

struct Slot {
    wanted: Wanted,
    running: Option<Running>,
    retry_at: Instant,
    backoff: Duration,
    /// Index into [`BUFFER_STEPS`].
    buffer: usize,
    /// Since when it is asked for.
    since: Instant,
    /// Since when nobody needs it.
    unneeded: Option<Instant>,
    /// The last failure told to the user, to not repeat it with every attempt.
    reported: Option<String>,
}

struct Clips {
    seen: u64,
    told: Option<Instant>,
}

pub(crate) struct Supervisor {
    backend: Box<dyn Backend>,
    shared: Arc<Shared>,
    config: EngineConfig,
    slots: HashMap<Endpoint, Slot>,
    next_poll: Option<Instant>,
    enumeration_failed: bool,
    clips: HashMap<MeterPoint, Clips>,
    late_blocks: u64,
    promoter: Promoter,
    /// The engine is about to end.
    stop: Arc<AtomicBool>,
}

impl Supervisor {
    /// Once `stop` is set, no other stream is opened.
    pub fn new(
        backend: Box<dyn Backend>,
        shared: Arc<Shared>,
        config: EngineConfig,
        stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            backend,
            shared,
            config,
            slots: HashMap::new(),
            next_poll: None,
            enumeration_failed: false,
            clips: HashMap::new(),
            late_blocks: 0,
            promoter: Promoter::default(),
            stop,
        }
    }

    /// Raises the priority of another thread of the engine.
    /// Returns whether to try again later.
    pub fn promote(&mut self, thread: i64) -> bool {
        self.promoter.promote(thread) == Promotion::Later
    }

    /// One round. Called whenever something changed, and a few times a second anyway.
    pub fn tick(&mut self, now: Instant) {
        self.shared.collect_garbage();
        if self.next_poll.is_none_or(|at| now >= at) {
            self.poll_devices();
            self.next_poll = Some(now + self.config.device_poll);
        }
        if self.reconcile(now) {
            let soon = now + EAGER_POLL;
            self.next_poll = Some(self.next_poll.map_or(soon, |at| at.min(soon)));
        }
        self.report(now);
    }

    fn poll_devices(&mut self) {
        let new = match self.backend.devices() {
            Ok(devices) => devices,
            Err(error) => {
                // Not knowing the devices does not mean that they are gone. Streams that did end say
                // so themselves, or stop calling back.
                if !std::mem::replace(&mut self.enumeration_failed, true) {
                    log::warn!("cannot list audio devices: {error}");
                }
                return;
            }
        };
        self.enumeration_failed = false;
        let old = std::mem::replace(&mut *self.shared.devices.lock(), new.clone());
        if old == new {
            return;
        }
        for direction in [Direction::Input, Direction::Output] {
            let default = |list: &DeviceList| list.default_device(direction).map(|d| d.id.clone());
            let device = default(&new);
            if default(&old) != device {
                self.shared
                    .events
                    .publish(AudioEvent::DefaultChanged { direction, device });
            }
        }
        self.shared.events.publish(AudioEvent::DevicesChanged(new));
    }

    /// Closes every stream because there is no mixer left to serve.
    pub fn shut_down(&mut self) {
        for (endpoint, slot) in self.slots.drain() {
            if let Some(running) = &slot.running {
                let device = &running.device;
                log::info!("audio device {device} is closed, the mixer has ended");
            }
            drop(slot);
            self.shared.set_state(endpoint, StreamState::Idle);
        }
    }

    /// Opens and closes streams. Returns whether a device that was asked for just now is missing.
    fn reconcile(&mut self, now: Instant) -> bool {
        let wanted = self.shared.wanted();
        let gone: Vec<Endpoint> = self
            .slots
            .iter()
            .filter(|(_, slot)| !wanted.iter().any(|(wanted, _)| *wanted == slot.wanted))
            .map(|(endpoint, _)| *endpoint)
            .collect();
        for endpoint in gone {
            if let Some(slot) = self.slots.remove(&endpoint) {
                if let Some(running) = &slot.running {
                    let device = &running.device;
                    log::info!(
                        "audio device {device} is closed, {endpoint:?} asks for another or none"
                    );
                    self.shared.disconnect(&slot.wanted);
                }
                self.shared.set_state(endpoint, StreamState::Idle);
            }
        }
        let devices = self.shared.devices.lock().clone();
        let mut missing = false;
        for (wanted, needed) in wanted {
            // Opening one may take seconds, and the user may be waiting for the end.
            if self.stop.load(Ordering::Acquire) {
                return false;
            }
            let endpoint = wanted.endpoint;
            let mut slot = self.slots.remove(&endpoint).unwrap_or_else(|| Slot {
                wanted,
                running: None,
                retry_at: now,
                backoff: RETRY,
                buffer: 0,
                since: now,
                unneeded: None,
                reported: None,
            });
            slot.unneeded = match needed {
                true => None,
                false => slot.unneeded.or(Some(now)),
            };
            self.maintain(&mut slot, &devices, now);
            let target = devices.resolve(endpoint.direction(), &slot.wanted.selection);
            missing |= target.is_none() && now.duration_since(slot.since) < EAGER;
            self.slots.insert(endpoint, slot);
        }
        missing
    }

    fn maintain(&mut self, slot: &mut Slot, devices: &DeviceList, now: Instant) {
        let endpoint = slot.wanted.endpoint;
        let direction = endpoint.direction();
        let target = devices.resolve(direction, &slot.wanted.selection);

        if let Some(running) = &mut slot.running {
            if !running.health.is_opening()
                && let Some(state) = running.opening.take()
            {
                running.since = now;
                self.announce(endpoint, state);
            }
            let callbacks = running.health.callbacks();
            // Nothing comes from a device that rests, but from one that delivers something must.
            let pauses = (running.may_pause || running.health.may_pause())
                && !(direction == Direction::Input && self.backend.is_delivering(&running.device));
            let rests = pauses || running.stats.is_asleep() || running.opening.is_some();
            // The round before may have been a while ago, and only the time from now on counts.
            if std::mem::replace(&mut running.rested, rests)
                || rests
                || callbacks != running.callbacks
            {
                running.callbacks = callbacks;
                running.progress = now;
            }
            if running.promote_at.is_some_and(|at| now >= at) && running.health.thread() != 0 {
                running.promote_at = match self.promoter.promote(running.health.thread()) {
                    Promotion::Settled => None,
                    Promotion::Later => Some(now + PROMOTE_AGAIN),
                };
            }
            if let Some(code) = running.health.take_low_priority() {
                self.promoter.note_refusal(code);
            }
            if running.opening.is_none() && now.duration_since(running.since) > STABLE {
                slot.backoff = RETRY;
                slot.reported = None;
            }

            if (slot.unneeded).is_some_and(|since| now.duration_since(since) > LINGER) {
                log::info!("audio device {} is closed, nobody needs it", running.device);
                slot.running = None;
                self.shared.disconnect(&slot.wanted);
                self.shared.set_state(endpoint, StreamState::Idle);
                return;
            }
            let present = devices.find(direction, &running.device).is_some();
            let fault = running.health.fault();
            let stalled = now.duration_since(running.progress) > STALL;
            let moved = target.is_some_and(|target| target.id != running.device);
            if present && fault.is_none() && !stalled && !moved {
                return;
            }
            let device = running.device.clone();
            let may_pause = running.may_pause || running.health.may_pause();
            let refusal = running.health.refusal().map(str::to_owned);
            slot.running = None;
            self.shared.disconnect(&slot.wanted);
            if !present || fault == Some(StreamFault::DeviceLost) {
                log::info!("audio device {device} is gone");
                self.shared
                    .events
                    .publish(AudioEvent::DeviceLost { endpoint, device });
                // The device list may still be the one from before.
                self.next_poll = None;
                slot.retry_at = if present { now + RETRY } else { now };
            } else if moved {
                log::info!("audio device {device} is closed, {endpoint:?} moves to another");
            } else {
                // Reopening at once is right for a changed format, and the backoff limits the rest.
                slot.retry_at = now
                    + if fault == Some(StreamFault::Invalidated) {
                        Duration::ZERO
                    } else {
                        slot.backoff
                    };
                slot.backoff = (slot.backoff * 2).min(MAX_RETRY);
                // A stream that was lost is no sign of a buffer that does not suit the device.
                if stalled && !may_pause {
                    slot.buffer = (slot.buffer + 1) % BUFFER_STEPS.len();
                }
                let reason = refusal.unwrap_or_else(|| {
                    if stalled {
                        "the device stopped delivering or taking audio".into()
                    } else {
                        "the audio system ended the stream".into()
                    }
                });
                self.fail(slot, reason);
            }
        }

        let Some(target) = target else {
            let reason = match &slot.wanted.selection {
                DeviceSelection::Id(id) => format!("{} is not connected", id.name()),
                DeviceSelection::DefaultLoopback => {
                    "the system does not offer to record what the default output plays".into()
                }
                _ => match direction {
                    Direction::Input => "there is no input device".into(),
                    Direction::Output => "there is no output device".into(),
                },
            };
            self.shared
                .set_state(endpoint, StreamState::Waiting(reason));
            // Open at once when it comes back.
            slot.retry_at = now;
            return;
        };
        if slot.unneeded.is_some() {
            // It is there, and is opened when somebody needs it.
            self.shared.set_state(endpoint, StreamState::Idle);
            return;
        }
        if now < slot.retry_at {
            return;
        }
        match self.open(&slot.wanted, target, slot.buffer, now) {
            Ok(None) => {}
            Ok(Some(mut running)) => {
                if !running.health.is_opening()
                    && let Some(state) = running.opening.take()
                {
                    self.announce(endpoint, state);
                }
                slot.running = Some(running);
            }
            // An answer may come at any moment, and the user is looking at the question already.
            Err(error @ AudioError::PermissionPending { .. }) => {
                slot.retry_at = now.max(Instant::now()) + RETRY;
                self.shared
                    .set_state(endpoint, StreamState::Waiting(error.to_string()));
            }
            Err(error) => {
                // A server that takes its time with a stream that may pause is no sign of a buffer that
                // does not suit the device.
                let pauses = target.is_loopback || self.backend.may_pause(target);
                if matches!(error, AudioError::UnsupportedFormat(_))
                    || matches!(error, AudioError::Timeout(_)) && !pauses
                {
                    slot.buffer = (slot.buffer + 1) % BUFFER_STEPS.len();
                }
                // Opening may have taken seconds.
                slot.retry_at = now.max(Instant::now()) + slot.backoff;
                slot.backoff = (slot.backoff * 2).min(MAX_RETRY);
                self.fail(slot, error.to_string());
            }
        }
    }

    /// Tells that a stream is open.
    fn announce(&self, endpoint: Endpoint, state: StreamState) {
        if let StreamState::Running { device, format, .. } = &state {
            log::info!("audio device {device} is open for {endpoint:?} at {format:?}");
            self.shared.events.publish(AudioEvent::StreamStarted {
                endpoint,
                device: device.clone(),
                format: *format,
            });
        }
        self.shared.set_state(endpoint, state);
    }

    fn fail(&self, slot: &mut Slot, reason: String) {
        let endpoint = slot.wanted.endpoint;
        self.shared
            .set_state(endpoint, StreamState::Waiting(reason.clone()));
        if slot.reported.as_ref() != Some(&reason) {
            log::warn!("audio stream for {endpoint:?} failed: {reason}");
            slot.reported = Some(reason.clone());
            self.shared
                .events
                .publish(AudioEvent::StreamFailed { endpoint, reason });
        }
    }

    /// Opens a stream and connects it. `None` means it is not wanted any more.
    fn open(
        &mut self,
        wanted: &Wanted,
        device: &DeviceInfo,
        buffer: usize,
        now: Instant,
    ) -> Result<Option<Running>, AudioError> {
        let direction = wanted.endpoint.direction();
        let format = self.backend.format(&device.id, direction)?;
        let engine = self.shared.format;
        let frames = format.frames_in(self.config.device_buffer) as u32;
        let request = StreamRequest {
            format,
            buffer_frames: BUFFER_STEPS[buffer].map(|step| (frames * step).max(16)),
        };
        let (input, output) = match direction {
            Direction::Input => (format, engine),
            Direction::Output => (engine, format),
        };
        let (writer, reader) = ring(RingSpec {
            input,
            output,
            pace: Pace::Live,
            margin: self.config.safety_margin,
            adaptive: true,
            capacity: Duration::from_secs(1),
        })?;
        let stats = writer.stats().clone();
        let (health, stream, end) = match direction {
            Direction::Input => {
                let sink = CaptureSink::new(writer);
                let health = sink.health().clone();
                let stream = self.backend.open_input(&device.id, request, sink)?;
                (health, stream, StreamEnd::Input(reader))
            }
            Direction::Output => {
                let feed = PlaybackFeed::new(reader);
                let health = feed.health().clone();
                let stream = self.backend.open_output(&device.id, request, feed)?;
                (health, stream, StreamEnd::Output(writer))
            }
        };
        if !self.shared.connect(wanted, end)? {
            return Ok(None);
        }
        // Opening may have taken a while, which must not count as a stall.
        let started = now.max(Instant::now());
        let state = StreamState::Running {
            device: device.id.clone(),
            name: device.name.clone(),
            format,
        };
        Ok(Some(Running {
            device: device.id.clone(),
            opening: Some(state),
            may_pause: self.backend.may_pause(device),
            _stream: stream,
            callbacks: health.callbacks(),
            health,
            stats,
            since: started,
            progress: started,
            rested: false,
            promote_at: Some(started),
            seen_xruns: 0,
        }))
    }

    /// Turns counters into events.
    fn report(&mut self, now: Instant) {
        let events = &self.shared.events;
        for (endpoint, slot) in &mut self.slots {
            let Some(running) = &mut slot.running else {
                continue;
            };
            let xruns = running.health.xruns();
            (running.stats.device_xruns).store(xruns, Ordering::Relaxed);
            let total = running.stats.underruns.load(Ordering::Relaxed) + xruns;
            let count = total - running.seen_xruns;
            if count > 0 {
                running.seen_xruns = total;
                let endpoint = *endpoint;
                events.publish(AudioEvent::Xrun { endpoint, count });
            }
        }

        let late = self.shared.engine.late_blocks.load(Ordering::Relaxed);
        let blocks = late - self.late_blocks;
        if blocks > 0 {
            self.late_blocks = late;
            events.publish(AudioEvent::EngineLate { blocks });
        }

        let counts = self.shared.clip_counts();
        self.clips
            .retain(|point, _| counts.iter().any(|(p, _)| p == point));
        for (point, count) in counts {
            let clips = self.clips.entry(point).or_insert(Clips {
                seen: 0,
                told: None,
            });
            let due = clips
                .told
                .is_none_or(|at| now.duration_since(at) >= CLIP_INTERVAL);
            if count != clips.seen && due {
                clips.seen = count;
                clips.told = Some(now);
                events.publish(AudioEvent::Clipped(point));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChannelConfig, ChannelId, MixId, SourceConfig};
    use crate::engine::OfflineMixer;
    use crate::handle::MixerHandle;
    use crate::tap::TapPoint;
    use deck_core::flume;
    use deck_core::media::AudioFormat;
    use parking_lot::Mutex;

    #[derive(Default)]
    struct World {
        devices: DeviceList,
        /// Open inputs and outputs by device.
        sinks: HashMap<DeviceId, CaptureSink>,
        feeds: HashMap<DeviceId, PlaybackFeed>,
        requests: Vec<(DeviceId, Option<u32>)>,
        failure: Option<fn() -> AudioError>,
        may_pause: bool,
        /// Whether inputs are still to be opened when the backend returns.
        answers_late: bool,
        /// Whether inputs are known to deliver.
        delivers: bool,
        /// How many of the next listings fail.
        bad_listings: u32,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<World>>);

    struct Guard(Fake, DeviceId);

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut world = self.0.0.lock();
            world.sinks.remove(&self.1);
            world.feeds.remove(&self.1);
        }
    }

    impl Fake {
        fn plug(&self, name: &str, direction: Direction, is_default: bool) {
            let mut world = self.0.lock();
            if is_default {
                let same = world.devices.0.iter_mut();
                same.filter(|d| d.direction == direction)
                    .for_each(|d| d.is_default = false);
            }
            world.devices.0.push(DeviceInfo {
                id: id(name),
                name: name.into(),
                direction,
                is_default,
                is_loopback: false,
                format: None,
            });
        }

        fn unplug(&self, name: &str) {
            self.0.lock().devices.0.retain(|d| d.id != id(name));
        }

        fn is_open(&self, name: &str) -> bool {
            let world = self.0.lock();
            world.sinks.contains_key(&id(name)) || world.feeds.contains_key(&id(name))
        }

        fn begin(&self, id: &DeviceId, request: StreamRequest) -> Result<(), AudioError> {
            let mut world = self.0.lock();
            world.requests.push((id.clone(), request.buffer_frames));
            world.failure.map_or(Ok(()), |failure| Err(failure()))
        }

        fn capture(&self, name: &str, value: f32, now: Duration) {
            let mut world = self.0.lock();
            let sink = world.sinks.get_mut(&id(name)).unwrap();
            // The first of these samples is 10 ms older than the last.
            sink.write(&[value; 441], now, Duration::from_millis(13), |s| s);
        }
    }

    impl Backend for Fake {
        fn devices(&mut self) -> Result<DeviceList, AudioError> {
            let mut world = self.0.lock();
            if world.bad_listings > 0 {
                world.bad_listings -= 1;
                return Err(AudioError::Timeout("listing devices"));
            }
            Ok(world.devices.clone())
        }

        fn may_pause(&self, _: &DeviceInfo) -> bool {
            self.0.lock().may_pause
        }

        fn is_delivering(&self, _: &DeviceId) -> bool {
            self.0.lock().delivers
        }

        fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
            Ok(AudioFormat::new(44_100, 1))
        }

        fn open_input(
            &mut self,
            id: &DeviceId,
            request: StreamRequest,
            sink: CaptureSink,
        ) -> Result<OpenStream, AudioError> {
            self.begin(id, request)?;
            let mut world = self.0.lock();
            if world.answers_late {
                sink.health().set_opening();
            }
            world.sinks.insert(id.clone(), sink);
            drop(world);
            Ok(OpenStream::new(Guard(self.clone(), id.clone())))
        }

        fn open_output(
            &mut self,
            id: &DeviceId,
            request: StreamRequest,
            feed: PlaybackFeed,
        ) -> Result<OpenStream, AudioError> {
            self.begin(id, request)?;
            self.0.lock().feeds.insert(id.clone(), feed);
            Ok(OpenStream::new(Guard(self.clone(), id.clone())))
        }
    }

    fn id(name: &str) -> DeviceId {
        DeviceId::new(format!("fake:{name}"))
    }

    struct Rig {
        world: Fake,
        supervisor: Supervisor,
        mixer: OfflineMixer,
        handle: MixerHandle,
        events: flume::Receiver<AudioEvent>,
        now: Instant,
        stop: Arc<AtomicBool>,
    }

    impl Rig {
        fn new() -> Self {
            let mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
            let handle = mixer.handle();
            let world = Fake::default();
            let stop = Arc::<AtomicBool>::default();
            Self {
                supervisor: Supervisor::new(
                    Box::new(world.clone()),
                    handle.shared().clone(),
                    EngineConfig::default(),
                    stop.clone(),
                ),
                stop,
                events: handle.subscribe(),
                world,
                mixer,
                handle,
                now: Instant::now(),
            }
        }

        /// Lets time pass and does a round.
        #[track_caller]
        fn after(&mut self, seconds: f64) {
            self.now += Duration::from_secs_f64(seconds);
            self.supervisor.tick(self.now);
            self.mixer.process(Duration::from_secs(1));
        }

        fn events(&self) -> Vec<AudioEvent> {
            self.events
                .drain()
                .filter(|event| !matches!(event, AudioEvent::DevicesChanged(_)))
                .collect()
        }

        fn mic(&self, device: DeviceSelection) -> ChannelId {
            let source = SourceConfig::Device { device };
            self.handle
                .add_channel(ChannelConfig::new("Mic", source))
                .unwrap()
        }
    }

    #[test]
    fn a_default_device_that_changes_is_followed() {
        let mut rig = Rig::new();
        rig.world.plug("speakers", Direction::Output, true);
        rig.handle
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        rig.after(0.0);
        assert!(rig.world.is_open("speakers"));
        let events = rig.events();
        assert!(
            matches!(&events[0], AudioEvent::DefaultChanged { device: Some(d), .. } if *d == id("speakers"))
        );
        assert!(
            matches!(&events[1], AudioEvent::StreamStarted { device, .. } if *device == id("speakers"))
        );

        rig.world.plug("headset", Direction::Output, true);
        rig.after(1.1);
        assert!(!rig.world.is_open("speakers"));
        assert!(rig.world.is_open("headset"));

        // Pulling the headset is a loss, and the next poll finds the next default.
        rig.events();
        rig.world.unplug("headset");
        rig.world.0.lock().devices.0[0].is_default = true;
        rig.after(1.1);
        rig.after(0.1);
        assert!(rig.world.is_open("speakers"));
        let events = rig.events();
        assert!(events.iter().any(
            |e| matches!(e, AudioEvent::DeviceLost { device, .. } if *device == id("headset"))
        ));
        let state = rig
            .handle
            .stream_status(Endpoint::Mix(MixId::Monitor))
            .state;
        assert!(matches!(state, StreamState::Running { name, .. } if name == "speakers"));
    }

    /// A tap is silent until its device is open, so whoever has it asks for the state.
    #[test]
    fn a_tap_tells_which_device_it_waits_for() {
        let mut rig = Rig::new();
        rig.world.plug("laptop", Direction::Input, true);
        let tap = (rig.handle)
            .capture_device(DeviceSelection::Id(id("usb")))
            .unwrap();
        let handle = rig.handle.clone();
        let state = |tap: &crate::Tap| handle.stream_status(tap.endpoint().unwrap()).state;
        assert_eq!(state(&tap), StreamState::Idle);
        rig.after(0.0);
        assert!(matches!(state(&tap), StreamState::Waiting(reason) if reason.contains("usb")));
        rig.world.plug("usb", Direction::Input, false);
        rig.after(1.1);
        assert!(matches!(state(&tap), StreamState::Running { name, .. } if name == "usb"));

        let mic = rig.mic(DeviceSelection::Id(id("laptop")));
        rig.after(0.1);
        let channel = rig.handle.tap(TapPoint::ChannelPreFader(mic)).unwrap();
        assert_eq!(channel.endpoint(), Some(Endpoint::Channel(mic)));
        assert!(matches!(state(&channel), StreamState::Running { name, .. } if name == "laptop"));
        let mix = rig.handle.tap(TapPoint::Mix(MixId::Monitor)).unwrap();
        assert_eq!(mix.endpoint(), None);
    }

    #[test]
    fn a_chosen_device_is_waited_for_and_never_replaced() {
        let mut rig = Rig::new();
        rig.world.plug("laptop", Direction::Input, true);
        rig.world.plug("usb", Direction::Input, false);
        let mic = rig.mic(DeviceSelection::Id(id("usb")));
        rig.after(0.0);
        assert!(rig.world.is_open("usb"));

        rig.world.unplug("usb");
        rig.after(1.1);
        rig.after(5.0);
        assert!(!rig.world.is_open("usb") && !rig.world.is_open("laptop"));
        let status = rig.handle.stream_status(Endpoint::Channel(mic));
        assert_eq!(
            status.state,
            StreamState::Waiting("usb is not connected".into())
        );

        rig.world.plug("usb", Direction::Input, false);
        rig.after(1.1);
        assert!(rig.world.is_open("usb"));
        rig.handle.remove_channel(mic).unwrap();
        rig.after(0.1);
        assert!(!rig.world.is_open("usb"));
        let status = rig.handle.stream_status(Endpoint::Channel(mic));
        assert_eq!(status.state, StreamState::Idle);
    }

    #[test]
    fn the_microphone_is_open_only_while_somebody_needs_it() {
        let mut rig = Rig::new();
        rig.world.plug("mic", Direction::Input, true);
        rig.world.plug("cable", Direction::Output, false);
        let mic = rig.mic(DeviceSelection::Default);
        let cable = DeviceSelection::Id(id("cable"));
        rig.handle.select_output(MixId::Microphone, cable).unwrap();
        rig.handle.set_metering(false);
        let callers = Endpoint::Mix(MixId::Microphone);
        rig.handle.set_in_use(callers, false);
        rig.after(0.0);
        assert!(!rig.world.is_open("mic"), "nobody listens");
        assert!(rig.world.is_open("cable"));

        // A program opens the virtual microphone.
        rig.handle.set_in_use(callers, true);
        rig.after(0.1);
        assert!(rig.world.is_open("mic"));
        // This test captures nothing, which must not look like a dead stream.
        let rest = |rig: &Rig| rig.world.0.lock().sinks[&id("mic")].health().set_pausing();
        rest(&rig);
        rig.handle.set_muted(mic, true).unwrap();
        rig.after(20.0);
        assert!(rig.world.is_open("mic"), "push to talk must not lose words");
        rig.handle.set_in_use(callers, false);
        rig.after(0.1);
        rig.after(5.0);
        assert!(rig.world.is_open("mic"), "not at once");
        rig.after(6.0);
        assert!(!rig.world.is_open("mic"));
        let status = rig.handle.stream_status(Endpoint::Channel(mic));
        assert_eq!(status.state, StreamState::Idle);

        // A recording of the stream, a look at the meters, hearing oneself.
        let tap = rig.handle.tap(TapPoint::Mix(MixId::Stream)).unwrap();
        rig.after(0.1);
        assert!(rig.world.is_open("mic"));
        rest(&rig);
        drop(tap);
        for _ in 0..3 {
            rig.mixer.housekeeping();
            rig.after(6.0);
        }
        assert!(!rig.world.is_open("mic"));
        rig.handle.set_metering(true);
        rig.after(0.1);
        assert!(rig.world.is_open("mic"));
    }

    #[test]
    fn a_device_is_recorded_past_the_mixer() {
        let mut rig = Rig::new();
        rig.world.plug("speakers", Direction::Output, true);
        rig.world.plug("speakers.monitor", Direction::Input, false);
        rig.world.0.lock().devices.0[1].is_loopback = true;
        let before = rig.handle.config();
        let tap = rig
            .handle
            .capture_device(DeviceSelection::DefaultLoopback)
            .unwrap();
        rig.after(0.0);
        assert!(rig.world.is_open("speakers.monitor"));
        for step in 0..40u32 {
            let now = Duration::from_secs(1) + Duration::from_millis(5) * step;
            if step % 2 == 0 {
                rig.world.capture("speakers.monitor", 0.25, now);
            }
            rig.mixer.process(now);
            rig.mixer.housekeeping();
        }
        let last = tap.receiver().drain().last().unwrap();
        assert!((last.samples()[0] - 0.25).abs() < 0.001);
        assert_eq!(rig.handle.config(), before);
        for mix in MixId::ALL {
            assert!(rig.mixer.output(mix).iter().all(|sample| *sample == 0.0));
        }
        assert!(rig.handle.meters().channels.is_empty());

        drop(tap);
        rig.mixer.process(Duration::from_secs(2));
        rig.mixer.housekeeping();
        rig.after(0.1);
        assert!(!rig.world.is_open("speakers.monitor"));
    }

    #[test]
    fn a_device_made_just_now_is_found_soon() {
        let mut rig = Rig::new();
        rig.after(0.0);
        rig.mic(DeviceSelection::Id(id("new")));
        rig.after(0.1);
        rig.world.plug("new", Direction::Input, false);
        rig.after(0.2);
        rig.after(0.1);
        assert!(rig.world.is_open("new"));
    }

    #[test]
    fn a_failing_device_is_retried_with_patience_and_reported_once() {
        let mut rig = Rig::new();
        rig.world.plug("usb", Direction::Input, true);
        rig.world.0.lock().failure = Some(|| AudioError::DeviceBusy);
        rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        for _ in 0..100 {
            rig.after(0.1);
        }
        let attempts = rig.world.0.lock().requests.len();
        assert!((4..=6).contains(&attempts), "{attempts} attempts in 10 s");
        let failures = rig.events();
        let failed = |e: &&AudioEvent| matches!(e, AudioEvent::StreamFailed { .. });
        assert_eq!(failures.iter().filter(failed).count(), 1);
        rig.world.0.lock().failure = None;
        rig.after(16.0);
        assert!(rig.world.is_open("usb"));
    }

    #[test]
    fn a_question_to_the_user_is_no_failure() {
        let mut rig = Rig::new();
        rig.world.plug("usb", Direction::Input, true);
        rig.world.0.lock().failure = Some(|| AudioError::PermissionPending {
            what: "use the microphone",
        });
        let mic = rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        for _ in 0..100 {
            rig.after(0.6);
        }
        let status = rig.handle.stream_status(Endpoint::Channel(mic));
        let StreamState::Waiting(reason) = status.state else {
            panic!("{status:?}");
        };
        assert!(reason.contains("allow Rizzy Deck"), "{reason}");
        let failed = |e: &AudioEvent| matches!(e, AudioEvent::StreamFailed { .. });
        assert!(!rig.events().iter().any(failed));
        // However long the user took, the answer counts at once.
        rig.world.0.lock().failure = None;
        rig.after(0.6);
        assert!(rig.world.is_open("usb"));
    }

    #[test]
    fn a_stream_that_may_pause_is_left_alone() {
        let mut rig = Rig::new();
        rig.world.plug("system", Direction::Input, true);
        rig.world.0.lock().may_pause = true;
        rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        for _ in 0..10 {
            rig.after(2.0);
        }
        assert_eq!(rig.world.0.lock().requests.len(), 1);
    }

    /// An application plays into the device of a channel, and the recording of it gets nothing: the
    /// sound server has dropped it without a word.
    #[test]
    fn a_stream_that_may_pause_and_misses_what_its_device_delivers_is_reopened() {
        let mut rig = Rig::new();
        rig.world.plug("channel", Direction::Input, true);
        rig.world.0.lock().may_pause = true;
        let channel = rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        rig.after(100.0);
        assert_eq!(rig.world.0.lock().requests.len(), 1, "nobody plays");

        // A sound that is heard.
        rig.world.0.lock().delivers = true;
        for step in 0..10 {
            rig.world
                .capture("channel", 0.25, Duration::from_secs(step));
            rig.after(1.0);
        }
        assert_eq!(rig.world.0.lock().requests.len(), 1, "all is well");
        rig.events();

        // A round that comes late, after a pause that ended just now.
        rig.world.0.lock().delivers = false;
        rig.after(1.0);
        rig.world.0.lock().delivers = true;
        rig.after(10.0);
        rig.after(2.0);
        assert_eq!(rig.world.0.lock().requests.len(), 1, "not at once");
        rig.after(1.5);
        let status = rig.handle.stream_status(Endpoint::Channel(channel));
        assert!(
            matches!(status.state, StreamState::Waiting(_)),
            "{status:?}"
        );
        let failed = |e: &AudioEvent| matches!(e, AudioEvent::StreamFailed { .. });
        assert!(rig.events().iter().any(failed));
        rig.after(1.0);
        let requests = rig.world.0.lock().requests.clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].1, requests[1].1, "the buffer was right");
        let status = rig.handle.stream_status(Endpoint::Channel(channel));
        assert!(matches!(status.state, StreamState::Running { .. }));

        // The sound ends, and the device rests again.
        rig.world.0.lock().delivers = false;
        rig.after(100.0);
        rig.after(100.0);
        assert_eq!(rig.world.0.lock().requests.len(), 2);
    }

    /// The sound server answers when it likes, as PipeWire does before the session manager runs.
    #[test]
    fn a_stream_counts_as_open_once_the_system_says_so() {
        let mut rig = Rig::new();
        rig.world.plug("channel", Direction::Input, true);
        rig.world.0.lock().answers_late = true;
        // It runs because this one wakes it, which is no reason to expect audio.
        rig.world.0.lock().delivers = true;
        let endpoint = Endpoint::Channel(rig.mic(DeviceSelection::Default));
        let health = |rig: &Rig| {
            let world = rig.world.0.lock();
            world.sinks[&id("channel")].health().clone()
        };
        let started = |e: &AudioEvent| matches!(e, AudioEvent::StreamStarted { .. });
        rig.after(0.0);
        health(&rig).set_pausing();
        rig.after(4.0);
        assert_eq!(rig.world.0.lock().requests.len(), 1);
        assert_eq!(rig.handle.stream_status(endpoint).state, StreamState::Idle);
        assert!(!rig.events().iter().any(started));

        // It gives up, more than once, with growing pauses and one report.
        for _ in 0..4 {
            health(&rig).refuse(&AudioError::Timeout("testing"));
            rig.after(0.1);
            let StreamState::Waiting(reason) = rig.handle.stream_status(endpoint).state else {
                panic!("it is not open");
            };
            assert!(reason.contains("testing"), "{reason}");
            assert!(!rig.world.is_open("channel"));
            rig.after(5.0);
            rig.after(5.0);
        }
        let requests = rig.world.0.lock().requests.clone();
        assert!(requests.len() > 2);
        assert!(requests.iter().all(|(_, buffer)| *buffer == Some(441)));
        let events = rig.events();
        let failed = |e: &&AudioEvent| matches!(e, AudioEvent::StreamFailed { .. });
        assert_eq!(events.iter().filter(failed).count(), 1);
        assert!(!events.iter().any(started));

        health(&rig).set_open();
        rig.after(0.1);
        let state = rig.handle.stream_status(endpoint).state;
        assert!(matches!(state, StreamState::Running { .. }), "{state:?}");
        assert!(rig.events().iter().any(started));
    }

    #[test]
    fn a_timeout_changes_the_buffer_only_of_a_device_that_always_delivers() {
        for (is_loopback, second) in [(true, 441), (false, 4 * 441)] {
            let mut rig = Rig::new();
            rig.world.plug("channel", Direction::Input, true);
            rig.world.0.lock().devices.0[0].is_loopback = is_loopback;
            rig.world.0.lock().failure = Some(|| AudioError::Timeout("testing"));
            rig.mic(DeviceSelection::Id(id("channel")));
            rig.after(0.0);
            rig.world.0.lock().failure = None;
            rig.after(1.0);
            let requests = rig.world.0.lock().requests.clone();
            let buffers: Vec<_> = requests.iter().map(|(_, buffer)| *buffer).collect();
            assert_eq!(buffers, [Some(441), Some(second)], "{is_loopback}");
        }
    }

    #[test]
    fn an_engine_that_ends_opens_nothing_more() {
        let mut rig = Rig::new();
        rig.world.plug("usb", Direction::Input, true);
        rig.mic(DeviceSelection::Default);
        rig.stop.store(true, Ordering::Release);
        rig.after(0.0);
        assert!(rig.world.0.lock().requests.is_empty());
    }

    #[test]
    fn a_silent_stream_is_reopened_with_a_larger_buffer() {
        let mut rig = Rig::new();
        rig.world.plug("usb", Direction::Input, true);
        rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        rig.after(1.0);
        rig.world.capture("usb", 0.0, Duration::ZERO);
        rig.after(2.5);
        assert_eq!(
            rig.world.0.lock().requests.len(),
            1,
            "it was alive just now"
        );
        rig.after(3.5);
        rig.after(1.0);
        let requests = rig.world.0.lock().requests.clone();
        assert_eq!(requests[0].1, Some(441));
        assert_eq!(requests[1].1, Some(4 * 441));
    }

    #[test]
    fn a_broken_stream_is_reopened() {
        let mut rig = Rig::new();
        rig.world.plug("usb", Direction::Input, true);
        rig.mic(DeviceSelection::Default);
        rig.after(0.0);
        let health = rig.world.0.lock().sinks[&id("usb")].health().clone();
        health.report_xrun();
        rig.after(0.1);
        assert!(
            rig.events()
                .iter()
                .any(|e| matches!(e, AudioEvent::Xrun { count: 1, .. }))
        );
        health.report_fault(StreamFault::Invalidated);
        rig.after(0.1);
        assert_eq!(rig.world.0.lock().requests.len(), 2);
        assert!(rig.world.is_open("usb"));
    }

    #[test]
    fn captured_audio_reaches_the_other_device_converted_twice() {
        let mut rig = Rig::new();
        rig.world.plug("mic", Direction::Input, true);
        rig.world.plug("speakers", Direction::Output, true);
        let mic = rig.mic(DeviceSelection::Default);
        rig.handle.set_hear_in_monitor(mic, true).unwrap();
        rig.handle
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        rig.after(0.0);
        let mut heard = [0.0f32; 441];
        for step in 0..200u32 {
            let now = Duration::from_secs(1) + Duration::from_millis(5) * step;
            if step % 2 == 0 {
                rig.world.capture("mic", 0.25, now);
            }
            rig.mixer.process(now);
            if step % 2 == 1 {
                let mut world = rig.world.0.lock();
                let feed = world.feeds.get_mut(&id("speakers")).unwrap();
                feed.fill(&mut heard, now, Duration::ZERO);
            }
        }
        assert!(heard.iter().all(|s| (s - 0.25).abs() < 0.001), "{heard:?}");
        let status = rig.handle.stream_status(Endpoint::Channel(mic));
        assert!(status.latency > Duration::from_millis(15));
        assert!(status.latency < Duration::from_millis(40));
        assert!((rig.handle.meters().channels[0].1.peak[0] - 0.25).abs() < 0.001);
    }

    #[test]
    fn a_listing_that_fails_changes_nothing() {
        let mut rig = Rig::new();
        rig.world.plug("mic", Direction::Input, true);
        rig.world.plug("speakers", Direction::Output, true);
        rig.mic(DeviceSelection::Default);
        rig.handle
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        rig.after(0.0);
        let devices = rig.handle.devices();
        rig.events.drain().for_each(drop);

        rig.world.0.lock().bad_listings = 3;
        for _ in 0..5 {
            for name in ["mic", "speakers"] {
                let mut world = rig.world.0.lock();
                if let Some(sink) = world.sinks.get_mut(&id(name)) {
                    sink.write(&[0.0; 441], Duration::ZERO, Duration::ZERO, |s| s);
                }
                if let Some(feed) = world.feeds.get_mut(&id(name)) {
                    feed.fill(&mut [0.0; 441], Duration::ZERO, Duration::ZERO);
                }
            }
            rig.after(1.1);
        }
        assert_eq!(rig.world.0.lock().bad_listings, 0);
        assert_eq!(rig.world.0.lock().requests.len(), 2, "nothing was reopened");
        assert_eq!(rig.handle.devices(), devices);
        let events: Vec<_> = rig.events.drain().collect();
        let xrun = |e: &AudioEvent| matches!(e, AudioEvent::Xrun { .. });
        assert!(events.iter().all(xrun), "{events:?}");

        // A device that really is gone is still noticed.
        rig.world.unplug("mic");
        rig.after(1.1);
        assert!(!rig.world.is_open("mic") && rig.world.is_open("speakers"));
    }

    /// Records a click through a device with this period, and returns by how many milliseconds the
    /// time on the tap is off.
    fn tap_error(period_ms: u64, point: impl Fn(ChannelId) -> TapPoint, tap_first: bool) -> f64 {
        const MS: Duration = Duration::from_millis(1);
        /// From the last sample of a period to the callback.
        const DEVICE: Duration = Duration::from_millis(4);
        let mut rig = Rig::new();
        rig.world.plug("mic", Direction::Input, true);
        let mic = rig.mic(DeviceSelection::Default);
        rig.supervisor.tick(rig.now);
        let mut tap = tap_first.then(|| rig.handle.tap(point(mic)).unwrap());

        let period = Duration::from_millis(period_ms);
        let frames = 441 * period_ms as usize / 10;
        // A callback at `t` holds what was captured from `t - DEVICE - period` on.
        let click = 1_000 * MS + period * (3_000 / period_ms as u32) + period / 2;
        let mut loudest = (0.0f32, Duration::ZERO);
        for step in 0..1_000u32 {
            let now = 1_000 * MS + 5 * MS * step;
            if u64::from(step) * 5 % period_ms == 0 {
                let first = now - DEVICE - period;
                let mut samples = vec![0.0f32; frames];
                if let Some(into) = click.checked_sub(first)
                    && into < period
                {
                    samples[(into.as_secs_f64() * 44_100.0) as usize] = 1.0;
                }
                let mut world = rig.world.0.lock();
                let sink = world.sinks.get_mut(&id("mic")).unwrap();
                sink.write(&samples, now, DEVICE + period, |s| s);
            }
            if step == 400 && tap.is_none() {
                tap = Some(rig.handle.tap(point(mic)).unwrap());
            }
            rig.mixer.process(now);
            rig.mixer.housekeeping();
            for chunk in tap.iter().flat_map(|tap| tap.receiver().drain()) {
                for (i, frame) in chunk.samples().chunks(2).enumerate() {
                    if frame[0].abs() > loudest.0 {
                        loudest = (frame[0].abs(), chunk.pts() + chunk.format().duration_of(i));
                    }
                }
            }
        }
        assert!(loudest.0 > 0.3, "the click was recorded");
        (loudest.1.as_secs_f64() - click.as_secs_f64()) * 1e3
    }

    #[test]
    fn taps_tell_when_audio_was_captured_whatever_the_period() {
        for period in [10, 20, 40, 100] {
            for tap_first in [false, true] {
                let channel = tap_error(period, TapPoint::ChannelPreFader, tap_first);
                let mix = tap_error(period, |_| TapPoint::Mix(MixId::Stream), tap_first);
                println!("{period} ms, tapped first: {tap_first}: {channel:.2} {mix:.2}");
                assert!(channel.abs() < 0.5, "{period} ms {tap_first}: {channel}");
                assert!(mix.abs() < 0.5, "{period} ms {tap_first}: {mix}");
            }
        }
    }

    #[test]
    fn clips_are_reported_but_not_in_a_flood() {
        let mut rig = Rig::new();
        let tone = SourceConfig::Tone {
            frequency: 440.0,
            level_db: 12.0,
        };
        let id = rig
            .handle
            .add_channel(ChannelConfig::new("", tone))
            .unwrap();
        for _ in 0..100 {
            rig.after(0.01);
        }
        let events = rig.events();
        let from_channel = AudioEvent::Clipped(MeterPoint::Channel(id));
        let count = events.iter().filter(|e| **e == from_channel).count();
        assert!((1..=2).contains(&count), "{count}");
        assert!(events.contains(&AudioEvent::Clipped(MeterPoint::Mix(MixId::Stream))));
    }
}
