//! Starting and stopping the mixer, and running it without devices.

use crate::config::MixId;
use crate::device::Backend;
use crate::error::AudioError;
use crate::graph::{Graph, queues};
use crate::handle::{AudioEvent, MixerHandle, Shared};
use crate::meter::{MeterCell, MeterInput};
use crate::priority;
use crate::supervisor::{PROMOTE_AGAIN, Supervisor};
use crate::system::SystemBackend;
use crate::tap::{TapEnd, TapReader};
use deck_core::flume;
use deck_core::media::{AudioFormat, MediaClock};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The mix thread gives up on blocks it is later than this with.
const MAX_LATE: Duration = Duration::from_millis(100);
/// After this long at rest, only one block of [`REST`] is mixed, to see whether something starts.
const REST_AFTER: Duration = Duration::from_secs(1);
const REST: u64 = 4;

/// Settings that are fixed while an engine runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineConfig {
    /// The format everything is mixed in: any rate from 8 to 192 kHz, mono or stereo.
    pub format: AudioFormat,
    /// Length of a mixed block. Shorter means less delay and more work.
    pub block: Duration,
    /// Buffer size asked of devices.
    pub device_buffer: Duration,
    /// Audio held back per device stream to ride out late threads. A stream that runs dry raises
    /// its own margin.
    pub safety_margin: Duration,
    /// How often devices are looked at.
    pub device_poll: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            format: AudioFormat::STEREO_48K,
            block: Duration::from_millis(5),
            device_buffer: Duration::from_millis(10),
            safety_margin: Duration::from_millis(5),
            device_poll: Duration::from_secs(1),
        }
    }
}

impl EngineConfig {
    fn block_frames(&self) -> Result<usize, AudioError> {
        let AudioFormat {
            sample_rate,
            channels,
        } = self.format;
        if !(8_000..=192_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
            return Err(AudioError::InvalidValue(format!(
                "the mixer cannot run at {sample_rate} Hz with {channels} channels"
            )));
        }
        let range = Duration::from_micros(500)..=Duration::from_millis(50);
        if !range.contains(&self.block) {
            return Err(AudioError::InvalidValue(format!(
                "a block of {:?} is not between {:?} and {:?}",
                self.block,
                range.start(),
                range.end()
            )));
        }
        Ok(self.format.frames_in(self.block))
    }
}

/// Everything but the threads.
struct Parts {
    graph: Graph,
    handle: MixerHandle,
    wake: flume::Receiver<()>,
    taps: flume::Receiver<TapReader>,
    block_frames: usize,
}

fn build(config: &EngineConfig) -> Result<Parts, AudioError> {
    let block_frames = config.block_frames()?;
    let AudioFormat {
        sample_rate,
        channels,
    } = config.format;
    let (rt_queues, control_queues) = queues();
    let cells: [Arc<MeterCell>; MixId::COUNT] = Default::default();
    let meters = cells.clone().map(|cell| MeterInput::new(cell, sample_rate));
    let graph = Graph::new(rt_queues, meters, sample_rate, channels, block_frames);
    let (wake_tx, wake) = flume::bounded(1);
    let (taps_tx, taps) = flume::unbounded();
    let handle = MixerHandle::new(
        control_queues,
        cells,
        config.format,
        block_frames,
        wake_tx,
        taps_tx,
    );
    Ok(Parts {
        graph,
        handle,
        wake,
        taps,
        block_frames,
    })
}

/// A running mixer with its threads and device streams. Dropping it stops everything.
///
/// It starts empty and silent; [`MixerHandle::apply_config`] brings in a saved mixer.
pub struct AudioEngine {
    handle: MixerHandle,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioEngine {
    /// Starts an engine on the system's audio devices.
    ///
    /// Succeeds without any device or audio server; both may appear later.
    pub fn start(config: EngineConfig) -> Result<Self, AudioError> {
        Self::start_with(config, Box::new(SystemBackend::new()))
    }

    /// Starts an engine on another audio system, such as [`NullBackend`](crate::NullBackend).
    pub fn start_with(config: EngineConfig, backend: Box<dyn Backend>) -> Result<Self, AudioError> {
        let Parts {
            mut graph,
            handle,
            wake,
            taps,
            block_frames,
        } = build(&config)?;
        // Should a later thread fail to start, dropping this ends the ones before it.
        let mut engine = Self {
            handle: handle.clone(),
            stop: Arc::default(),
            threads: Vec::new(),
        };

        let mix_thread = Arc::new(AtomicI64::new(0));
        let (stop, shared) = (engine.stop.clone(), handle.shared().clone());
        let id = mix_thread.clone();
        engine.spawn("audio-mix", move || {
            id.store(priority::thread_id(), Ordering::Relaxed);
            run_graph(&mut graph, &shared, block_frames, &stop);
        })?;

        let (stop, shared) = (engine.stop.clone(), handle.shared().clone());
        engine.spawn("audio-taps", move || run_taps(&taps, &shared, &stop))?;

        let (stop, shared) = (engine.stop.clone(), handle.shared().clone());
        engine.spawn("audio-devices", move || {
            let supervisor = Supervisor::new(backend, shared.clone(), config, stop.clone());
            run_devices(supervisor, &shared, &mix_thread, &wake, &stop);
        })?;
        Ok(engine)
    }

    fn spawn(
        &mut self,
        name: &str,
        body: impl FnOnce() + Send + 'static,
    ) -> Result<(), AudioError> {
        let thread = std::thread::Builder::new().name(name.into()).spawn(body)?;
        self.threads.push(thread);
        Ok(())
    }

    /// Controls this engine. Handles outlive it, but then only return errors.
    pub fn handle(&self) -> MixerHandle {
        self.handle.clone()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The device thread goes first, so that no stream outlives the mix thread it talks to.
        while let Some(thread) = self.threads.pop() {
            if thread.join().is_err() {
                log::error!("an audio thread panicked");
            }
        }
        self.handle.shared().collect_garbage();
    }
}

impl std::fmt::Debug for AudioEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioEngine")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

/// The device thread: looks after the streams, and notices when the mix thread is gone.
fn run_devices(
    mut supervisor: Supervisor,
    shared: &Shared,
    mix_thread: &AtomicI64,
    wake: &flume::Receiver<()>,
    stop: &AtomicBool,
) {
    let mut promote_at = Some(Instant::now());
    while !stop.load(Ordering::Acquire) {
        if !shared.is_mixing() {
            // The mix thread ends because of `stop`, which was set before, or because it panicked.
            if !stop.load(Ordering::Acquire) {
                log::error!("the mix thread has died");
                supervisor.shut_down();
                shared.events.publish(AudioEvent::EngineFailed);
            }
            return;
        }
        let thread = mix_thread.load(Ordering::Relaxed);
        if thread != 0 && promote_at.is_some_and(|at| Instant::now() >= at) {
            let again = supervisor.promote(thread);
            promote_at = again.then(|| Instant::now() + PROMOTE_AGAIN);
        }
        supervisor.tick(Instant::now());
        // Counters become events within a tenth of a second. A disconnected channel cannot happen,
        // since `shared` holds the sender.
        let _ = wake.recv_timeout(Duration::from_millis(100));
    }
    supervisor.shut_down();
}

/// The highest load of the last second.
#[derive(Default)]
struct PeakLoad {
    /// The highest of each part of a second, by the number of the part.
    parts: [f32; Self::PARTS as usize],
    /// The part that is measured now, counted from the start.
    now: u64,
}

impl PeakLoad {
    const PARTS: u64 = 10;

    /// Adds a block that began at `time` since the start, and returns the highest load.
    fn add(&mut self, time: Duration, load: f32) -> f32 {
        let part = (time.as_millis() as u64) * Self::PARTS / 1_000;
        // Those that nothing was measured in are over as well.
        for old in (self.now + 1..=part).rev().take(Self::PARTS as usize) {
            self.parts[(old % Self::PARTS) as usize] = 0.0;
        }
        self.now = part;
        let highest = &mut self.parts[(part % Self::PARTS) as usize];
        *highest = highest.max(load);
        self.parts.iter().copied().fold(0.0, f32::max)
    }
}

/// The mix thread: one block whenever the computer's clock says it is time.
fn run_graph(graph: &mut Graph, shared: &Shared, block_frames: usize, stop: &AtomicBool) {
    let rate = u128::from(shared.format.sample_rate);
    let time_of = |block: u64| {
        // Counted from the start, so that rounding never adds up.
        let nanos = u128::from(block) * block_frames as u128 * 1_000_000_000 / rate;
        Duration::from_nanos(nanos as u64)
    };
    let period = time_of(1);
    priority::promote_current(period);
    let start = Instant::now();
    let mut block = 0u64;
    let mut load = 0.0f32;
    let mut peak_load = PeakLoad::default();
    let mut resting = Duration::ZERO;
    while !stop.load(Ordering::Relaxed) {
        let due = start + time_of(block);
        let begin = Instant::now();
        let late = begin.saturating_duration_since(due);
        if late.is_zero() {
            std::thread::sleep(due - begin);
        } else if late > MAX_LATE {
            // The computer slept, or cannot keep up at all. Catching up would only make it worse.
            let skipped = (late.as_nanos() / period.as_nanos().max(1)) as u64;
            block += skipped;
            shared
                .engine
                .late_blocks
                .fetch_add(skipped, Ordering::Relaxed);
            continue;
        }
        let begin = Instant::now();
        graph.process(MediaClock::at(begin), MediaClock::at(due));
        let used = begin.elapsed().as_secs_f32() / period.as_secs_f32();
        load += (used - load) * 0.05;
        shared.engine.load.store(load.to_bits(), Ordering::Relaxed);
        let peak = peak_load.add(time_of(block), used);
        (shared.engine.peak_load).store(peak.to_bits(), Ordering::Relaxed);
        block += 1;
        if !graph.is_at_rest() {
            resting = Duration::ZERO;
        } else if resting < REST_AFTER {
            resting += period;
        } else {
            block += REST - 1;
        }
    }
}

/// Moves tapped audio from the rings to the receivers. Returns the taps still alive.
fn poll_taps(taps: &mut Vec<TapReader>, shared: &Shared) {
    taps.retain_mut(|tap| match tap.poll() {
        None => true,
        Some(TapEnd::Removed) => false,
        Some(TapEnd::Unwatched) => {
            shared.remove_tap(tap.id);
            false
        }
    });
}

fn run_taps(new: &flume::Receiver<TapReader>, shared: &Shared, stop: &AtomicBool) {
    let mut taps = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // Nothing to do without taps, so look less often.
        let wait = Duration::from_millis(if taps.is_empty() { 100 } else { 5 });
        if let Ok(tap) = new.recv_timeout(wait) {
            taps.push(tap);
        }
        poll_taps(&mut taps, shared);
    }
}

/// A mixer without threads and devices, driven by hand: for tests, and for rendering faster than
/// real time.
///
/// Channels that use a device stay silent; tones and pushed audio work as in [`AudioEngine`].
pub struct OfflineMixer {
    graph: Graph,
    handle: MixerHandle,
    // Kept so that the handle can always wake "the device thread".
    _wake: flume::Receiver<()>,
    new_taps: flume::Receiver<TapReader>,
    taps: Vec<TapReader>,
    blocks: u64,
    block_frames: usize,
}

impl OfflineMixer {
    /// An empty mixer.
    pub fn new(config: EngineConfig) -> Result<Self, AudioError> {
        let Parts {
            graph,
            handle,
            wake,
            taps,
            block_frames,
        } = build(&config)?;
        Ok(Self {
            graph,
            handle,
            _wake: wake,
            new_taps: taps,
            taps: Vec::new(),
            blocks: 0,
            block_frames,
        })
    }

    /// Controls this mixer. Changes take effect with the next [`Self::process`].
    pub fn handle(&self) -> MixerHandle {
        self.handle.clone()
    }

    /// Frames per block.
    pub fn block_frames(&self) -> usize {
        self.block_frames
    }

    /// Mixes one block. This is exactly the real-time function of the engine: it neither allocates
    /// nor locks. `now` is a time of [`MediaClock`], or of any simulated clock that the producers
    /// use as well.
    pub fn process(&mut self, now: Duration) {
        self.graph.process(now, now);
        self.blocks += 1;
    }

    /// The block [`Self::process`] made last, interleaved.
    pub fn output(&self, mix: MixId) -> &[f32] {
        self.graph.mix(mix)
    }

    /// Delivers tapped audio and frees what the mixer is done with; the engine has threads for
    /// that. Call it every now and then.
    pub fn housekeeping(&mut self) {
        self.taps.extend(self.new_taps.drain());
        poll_taps(&mut self.taps, self.handle.shared());
        self.handle.shared().collect_garbage();
    }

    /// Time covered by the blocks mixed so far.
    pub fn elapsed(&self) -> Duration {
        let frames = self.blocks as usize * self.block_frames;
        self.handle.format().duration_of(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChannelConfig, SourceConfig};
    use crate::device::NullBackend;
    use crate::processor::Processor;
    use std::sync::atomic::AtomicU64;

    /// Plays silence, as a sound file does before its first note.
    #[derive(Clone, Default)]
    struct Player {
        plays: Arc<AtomicBool>,
        blocks: Arc<AtomicU64>,
    }

    impl Processor for Player {
        fn prepare(&mut self, _: u32, _: u16, _: usize) {}

        fn process(&mut self, _: &mut [f32]) {
            self.blocks.fetch_add(1, Ordering::Relaxed);
        }

        fn is_active(&self) -> bool {
            self.plays.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn a_processor_that_plays_is_no_rest() {
        let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
        let handle = mixer.handle();
        let config = ChannelConfig::new("", SourceConfig::push("sounds"));
        let id = handle.add_channel(config).unwrap();
        let (channel, mix) = (Player::default(), Player::default());
        let processor =
            |player: &Player| -> Option<Box<dyn Processor>> { Some(Box::new(player.clone())) };
        handle.set_processor(id, processor(&channel)).unwrap();
        handle
            .set_mix_processor(MixId::Stream, processor(&mix))
            .unwrap();
        let mut rests = |channel_plays, mix_plays| {
            channel.plays.store(channel_plays, Ordering::Relaxed);
            mix.plays.store(mix_plays, Ordering::Relaxed);
            mixer.process(mixer.elapsed());
            mixer.graph.is_at_rest()
        };
        assert!(rests(false, false));
        assert!(!rests(true, false));
        assert!(!rests(false, true));
        assert!(rests(false, false));
    }

    #[test]
    fn a_player_without_an_output_keeps_time() {
        let engine = AudioEngine::start_with(EngineConfig::default(), Box::new(NullBackend));
        let engine = engine.unwrap();
        let handle = engine.handle();
        let config = ChannelConfig::new("", SourceConfig::push("sounds"));
        let id = handle.add_channel(config).unwrap();
        let player = Player::default();
        handle
            .set_processor(id, Some(Box::new(player.clone())))
            .unwrap();
        // Blocks per second of real time, of which there are 200.
        let speed = |time: Duration| {
            let (start, before) = (Instant::now(), player.blocks.load(Ordering::Relaxed));
            std::thread::sleep(time);
            let blocks = player.blocks.load(Ordering::Relaxed) - before;
            blocks as f64 / start.elapsed().as_secs_f64()
        };
        std::thread::sleep(REST_AFTER + Duration::from_millis(500));
        let resting = speed(Duration::from_secs(1));
        assert!(resting < 100.0, "{resting} blocks per second at rest");
        player.plays.store(true, Ordering::Relaxed);
        std::thread::sleep(REST_AFTER + Duration::from_millis(500));
        let playing = speed(Duration::from_secs(1));
        assert!(playing > 150.0, "{playing} blocks per second");
    }

    #[test]
    fn the_highest_load_is_that_of_the_last_second() {
        let mut peak = PeakLoad::default();
        let mut at = |millis, load| peak.add(Duration::from_millis(millis), load);
        assert_eq!(at(0, 0.2), 0.2);
        assert_eq!(at(5, 0.9), 0.9);
        assert_eq!(at(10, 0.1), 0.9);
        assert_eq!(at(995, 0.3), 0.9);
        assert_eq!(at(1_100, 0.1), 0.3);
        // Blocks were skipped while the computer slept.
        assert_eq!(at(60_000, 0.4), 0.4);
        assert_eq!(at(60_905, 0.1), 0.4);
        assert_eq!(at(61_005, 0.1), 0.1);
    }

    #[test]
    fn a_mix_thread_that_dies_is_reported() {
        for stopping in [false, true] {
            let mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
            let handle = mixer.handle();
            let events = handle.subscribe();
            // What a panic does to everything the mix thread owns.
            drop(mixer);
            let shared = handle.shared().clone();
            let config = EngineConfig::default();
            let stop = Arc::new(AtomicBool::new(stopping));
            let supervisor =
                Supervisor::new(Box::new(NullBackend), shared.clone(), config, stop.clone());
            let (_wake, wake) = flume::bounded(1);
            run_devices(supervisor, &shared, &AtomicI64::new(0), &wake, &stop);
            let events: Vec<_> = events.drain().collect();
            let expected: &[_] = if stopping {
                &[]
            } else {
                &[AudioEvent::EngineFailed]
            };
            assert_eq!(events, expected);
        }
    }
}
