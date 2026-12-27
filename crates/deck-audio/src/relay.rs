//! Carrying sound from some inputs to one output, next to the mixer.
//!
//! A [`Relay`] is a small engine of its own. What it carries does not pass the mixer, so it neither
//! waits for the mixer nor stops with it, except for a sound the mixer itself makes.

use crate::config::{ChannelConfig, ChannelId, MixId, MixerConfig, SendConfig, SourceConfig};
use crate::device::{Backend, DeviceSelection, Direction};
use crate::engine::{AudioEngine, EngineConfig};
use crate::error::AudioError;
use crate::handle::{Endpoint, MixerHandle, StreamState};
use crate::meter::Meter;
use crate::processor::Processor;
use crate::source::PushSpec;
use deck_core::flume::RecvTimeoutError;
use deck_core::media::AudioRx;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Something a [`Relay`] hears.
#[derive(Debug)]
pub enum RelayInput {
    /// An input device.
    Device(DeviceSelection),
    /// Audio from elsewhere in the program, such as a [`Tap`](crate::Tap) of the mixer.
    Fed(AudioRx),
}

/// Why a [`Relay`] carries nothing at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayProblem {
    /// The input that it cannot record, by its place in the list; those that are heard besides
    /// follow the others. `None` for the output.
    pub input: Option<usize>,
    /// The device is not there, and the relay goes on when it is.
    pub is_missing: bool,
    /// What the audio system says.
    pub reason: String,
}

/// The volume and mono switch of a [`Relay`], shared with the mix thread.
#[derive(Debug, Default)]
struct Level {
    /// Linear, as `f32` bits.
    gain: AtomicU32,
    mono: AtomicBool,
}

impl Level {
    fn set(&self, gain: f32, mono: bool) {
        let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        self.mono.store(mono, Ordering::Relaxed);
    }
}

/// Applies a [`Level`] to an input. A change takes some milliseconds, so that it does not click.
struct Leveler {
    level: Arc<Level>,
    /// Gain now, and how far both sides are mixed into one, from 0 to 1.
    gain: f32,
    mono: f32,
    /// The share of a change that is made with each frame.
    step: f32,
    channels: usize,
}

impl Leveler {
    fn new(level: Arc<Level>) -> Self {
        Self {
            level,
            gain: 0.0,
            mono: 0.0,
            step: 1.0,
            channels: 2,
        }
    }

    fn target(&self) -> (f32, f32) {
        let mono = self.level.mono.load(Ordering::Relaxed);
        let gain = f32::from_bits(self.level.gain.load(Ordering::Relaxed));
        (gain, f32::from(u8::from(mono)))
    }
}

impl Processor for Leveler {
    fn prepare(&mut self, sample_rate: u32, channels: u16, _: usize) {
        self.channels = usize::from(channels.max(1));
        self.step = 1.0 - (-1.0 / (0.003 * sample_rate as f32)).exp();
        (self.gain, self.mono) = self.target();
    }

    fn process(&mut self, samples: &mut [f32]) {
        let (gain, mono) = self.target();
        let glide = |from: f32, to: f32, step: f32| match (to - from).abs() < 1e-5 {
            true => to,
            false => from + (to - from) * step,
        };
        for frame in samples.chunks_exact_mut(self.channels) {
            self.gain = glide(self.gain, gain, self.step);
            self.mono = glide(self.mono, mono, self.step);
            if let [left, right] = frame {
                let middle = (*left + *right) / 2.0;
                *left += (middle - *left) * self.mono;
                *right += (middle - *right) * self.mono;
            }
            for sample in frame {
                *sample *= self.gain;
            }
        }
    }
}

/// Plays some inputs to an output, at a volume of its own. Dropping it ends that.
///
/// The devices are opened again when they come back, like those of the mixer.
#[derive(Debug)]
pub struct Relay {
    engine: AudioEngine,
    level: Arc<Level>,
    /// Those with the level, and after them those without it.
    inputs: Vec<ChannelId>,
    leveled: usize,
    stop: Arc<AtomicBool>,
    /// Something that it was fed with has ended.
    ended: Arc<AtomicBool>,
    feeders: Vec<JoinHandle<()>>,
}

impl Relay {
    /// Starts a relay at this volume, a linear factor. That is for the `inputs`, while what is heard
    /// `besides` goes to the output as it is. With [`DeviceSelection::None`] as the output it only measures.
    pub fn start(
        backend: Box<dyn Backend>,
        inputs: Vec<RelayInput>,
        besides: Vec<RelayInput>,
        output: DeviceSelection,
        gain: f32,
        mono: bool,
    ) -> Result<Self, AudioError> {
        let engine = AudioEngine::start_with(EngineConfig::default(), backend)?;
        let mixer = engine.handle();
        let level = Arc::new(Level::default());
        // Before anything can sound: one that is muted must not be heard for a moment.
        level.set(gain, mono);
        // A mixer that nobody hears opens its inputs only to measure them.
        mixer.set_metering(output == DeviceSelection::None);
        let leveled = inputs.len();
        let (inputs, fed) = connect(&mixer, inputs, besides, output, &level)?;
        let mut relay = Self {
            engine,
            level,
            inputs,
            leveled,
            stop: Arc::default(),
            ended: Arc::default(),
            feeders: Vec::new(),
        };
        for (id, rx) in fed {
            let (mixer, stop) = (mixer.clone(), relay.stop.clone());
            let ended = relay.ended.clone();
            let feeder = std::thread::Builder::new().name("audio-relay".to_owned());
            let feeder = feeder.spawn(move || {
                feed(&mixer, id, &rx, &stop);
                ended.store(true, Ordering::Release);
            })?;
            relay.feeders.push(feeder);
        }
        Ok(relay)
    }

    /// Changes the volume, as a linear factor, and whether both sides get the same.
    pub fn set_level(&self, gain: f32, mono: bool) {
        self.level.set(gain, mono);
    }

    /// Whether [`Self::meter`] is asked for. A relay without an output always measures.
    pub fn set_metering(&self, on: bool) {
        let mixer = self.engine.handle();
        mixer.set_metering(on || mixer.config().monitor.device == DeviceSelection::None);
    }

    /// What it plays, or what it hears if it only measures, without what is heard besides. Silence
    /// without [`Self::set_metering`].
    pub fn meter(&self) -> Meter {
        let meters = self.engine.handle().meters();
        if self.leveled == self.inputs.len() {
            return meters.monitor;
        }
        let mut all = Meter::default();
        for id in &self.inputs[..self.leveled] {
            let one = meters.channels.iter().find(|(known, _)| known == id);
            let Some((_, one)) = one else { continue };
            for side in 0..2 {
                all.peak[side] = all.peak[side].max(one.peak[side]);
                all.rms[side] = all.rms[side].max(one.rms[side]);
            }
            all.clipped += one.clipped;
        }
        all
    }

    /// Whether something that it was [fed](RelayInput::Fed) with has ended, such as a channel of the
    /// mixer that was removed. It stays silent then: start another one.
    pub fn has_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Why nothing is carried at the moment: a device is missing or cannot be opened.
    pub fn problem(&self) -> Option<RelayProblem> {
        let mixer = self.engine.handle();
        let inputs = self.inputs.iter().enumerate();
        let inputs = inputs.map(|(at, id)| (Some(at), Endpoint::Channel(*id)));
        let mut ends = inputs.chain([(None, Endpoint::Mix(MixId::Monitor))]);
        ends.find_map(|(input, end)| {
            let StreamState::Waiting(reason) = mixer.stream_status(end).state else {
                return None;
            };
            let config = mixer.config();
            let (side, device) = match input {
                None => (Direction::Output, config.monitor.device),
                Some(at) => {
                    let channel = config.channels.into_iter();
                    let mut channel = channel.filter(|channel| channel.id == self.inputs[at]);
                    let device = channel.find_map(|channel| match channel.source {
                        SourceConfig::Device { device } => Some(device),
                        _ => None,
                    })?;
                    (Direction::Input, device)
                }
            };
            Some(RelayProblem {
                input,
                is_missing: mixer.devices().resolve(side, &device).is_none(),
                reason,
            })
        })
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for feeder in self.feeders.drain(..) {
            if feeder.join().is_err() {
                log::error!("a thread of an audio relay panicked");
            }
        }
    }
}

type Fed = Vec<(ChannelId, AudioRx)>;

/// Sets up a mixer that adds the inputs.
fn connect(
    mixer: &MixerHandle,
    inputs: Vec<RelayInput>,
    besides: Vec<RelayInput>,
    output: DeviceSelection,
    level: &Arc<Level>,
) -> Result<(Vec<ChannelId>, Fed), AudioError> {
    // Nothing is to be played on the default output before the right one is chosen.
    let mut config = MixerConfig::default();
    config.monitor.device = output;
    mixer.apply_config(config)?;
    let mut ids = Vec::new();
    let mut fed = Vec::new();
    let inputs = inputs.into_iter().map(|input| (input, true));
    let besides = besides.into_iter().map(|input| (input, false));
    for (input, has_level) in inputs.chain(besides) {
        let source = match &input {
            RelayInput::Device(device) => SourceConfig::Device {
                device: device.clone(),
            },
            RelayInput::Fed(_) => SourceConfig::push("relay"),
        };
        let mut channel = ChannelConfig::new("", source);
        channel.monitor = SendConfig::default();
        channel.stream.muted = true;
        channel.to_microphone = false;
        // Until its level is there.
        channel.muted = has_level;
        let id = mixer.add_channel(channel)?;
        if has_level {
            let leveler = Leveler::new(level.clone());
            mixer.set_processor(id, Some(Box::new(leveler)))?;
            mixer.set_muted(id, false)?;
        }
        ids.push(id);
        if let RelayInput::Fed(rx) = input {
            fed.push((id, rx));
        }
    }
    Ok((ids, fed))
}

/// Pushes what arrives into a channel, in whatever format it comes, until either end is gone.
fn feed(mixer: &MixerHandle, id: ChannelId, rx: &AudioRx, stop: &AtomicBool) {
    let mut source: Option<crate::PushSource> = None;
    while !stop.load(Ordering::Acquire) {
        let chunk = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => chunk,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        source = source.filter(|s| !s.is_closed() && s.format() == chunk.format());
        if source.is_none() {
            match mixer.push_source(id, PushSpec::live(chunk.format())) {
                Ok(new) => source = Some(new),
                Err(error) => {
                    log::warn!("an audio relay ends: {error}");
                    return;
                }
            }
        }
        if let Some(source) = &mut source {
            source.push(chunk.samples());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OfflineMixer;
    use crate::device::{
        CaptureSink, DeviceId, DeviceInfo, DeviceList, OpenStream, PlaybackFeed, StreamRequest,
    };
    use deck_core::media::{AudioChunk, AudioFormat, AudioTx, audio_channel};

    #[test]
    fn the_level_glides_and_mono_is_the_mean() {
        let level = Arc::new(Level::default());
        level.set(1.0, false);
        let mut leveler = Leveler::new(level.clone());
        leveler.prepare(48_000, 2, 480);
        let mut run = |frames: usize| {
            let mut samples = [0.5, 0.1].repeat(frames);
            leveler.process(&mut samples);
            samples
        };
        assert_eq!(run(1), [0.5, 0.1], "no fade at the start");
        level.set(8.0, true);
        let samples = run(4_800);
        assert!((samples[0] - 0.5).abs() < 0.05, "no jump: {}", samples[0]);
        let end = &samples[samples.len() - 2..];
        assert!(end.iter().all(|s| (s - 2.4).abs() < 1e-3), "{end:?}");
        level.set(f32::NAN, false);
        assert_eq!(run(4_800)[9_598..], [0.0, 0.0]);
    }

    /// Feeds a tenth of a second of a constant into an input of a relay.
    fn say(handle: &MixerHandle, (id, rx): &(ChannelId, AudioRx), tx: AudioTx, sample: f32) {
        // Mono at another rate, as a program may play.
        let format = AudioFormat {
            sample_rate: 44_100,
            channels: 1,
        };
        let samples = vec![sample; 4_410];
        tx.send(AudioChunk::new(format, samples, Duration::ZERO).unwrap())
            .unwrap();
        drop(tx);
        feed(handle, *id, rx, &AtomicBool::new(false));
    }

    /// The highest samples of the monitor and the stream mix over the next blocks.
    fn loudest(mixer: &mut OfflineMixer) -> [f32; 2] {
        let mut loudest = [0.0f32; 2];
        // A live source is read by the clock, which has to move with the blocks.
        let start = deck_core::media::MediaClock::now();
        for _ in 0..20 {
            mixer.process(start + mixer.elapsed());
            mixer.housekeeping();
            for (mix, loudest) in [MixId::Monitor, MixId::Stream]
                .into_iter()
                .zip(&mut loudest)
            {
                let peak = mixer.output(mix).iter().fold(0.0f32, |a, b| a.max(b.abs()));
                *loudest = loudest.max(peak);
            }
        }
        loudest
    }

    /// An output that notes the highest sample.
    struct Listener(Arc<AtomicU32>);

    impl Backend for Listener {
        fn devices(&mut self) -> Result<DeviceList, AudioError> {
            Ok(DeviceList(vec![DeviceInfo {
                id: DeviceId::new("test:out"),
                name: "Out".into(),
                direction: Direction::Output,
                is_default: true,
                is_loopback: false,
                format: None,
            }]))
        }

        fn format(&mut self, _: &DeviceId, _: Direction) -> Result<AudioFormat, AudioError> {
            Ok(AudioFormat::STEREO_48K)
        }

        fn open_input(
            &mut self,
            id: &DeviceId,
            _: StreamRequest,
            _: CaptureSink,
        ) -> Result<OpenStream, AudioError> {
            Err(AudioError::InvalidValue(id.to_string()))
        }

        fn open_output(
            &mut self,
            _: &DeviceId,
            _: StreamRequest,
            mut feed: PlaybackFeed,
        ) -> Result<OpenStream, AudioError> {
            let loudest = self.0.clone();
            let (alive, ended) = deck_core::flume::bounded::<()>(0);
            std::thread::spawn(move || {
                let mut block = [0.0f32; 960];
                let pause = Duration::from_millis(10);
                while ended.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
                    let now = deck_core::media::MediaClock::now();
                    feed.fill(&mut block, now, pause);
                    let peak = block.iter().fold(0.0f32, |a, b| a.max(b.abs()));
                    // The bits of positive numbers are in their order.
                    loudest.fetch_max(peak.to_bits(), Ordering::Relaxed);
                }
            });
            Ok(OpenStream::new(alive))
        }
    }

    #[test]
    fn a_silent_relay_is_silent_from_the_start() {
        let loudest = Arc::new(AtomicU32::new(0));
        let (tx, rx) = audio_channel();
        let samples = vec![0.5; 960];
        let feeder = std::thread::spawn(move || {
            let chunk =
                || AudioChunk::new(AudioFormat::STEREO_48K, samples.clone(), Duration::ZERO);
            // Ends with the relay.
            while tx.send(chunk().unwrap()).is_ok() {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let backend = Box::new(Listener(loudest.clone()));
        let inputs = vec![RelayInput::Fed(rx)];
        let output = DeviceSelection::Default;
        let relay = Relay::start(backend, inputs, Vec::new(), output, 0.0, false).unwrap();
        // Whoever starts it may be late with the next word.
        std::thread::sleep(Duration::from_millis(500));
        let heard = || f32::from_bits(loudest.load(Ordering::Relaxed));
        assert_eq!(heard(), 0.0);
        relay.set_level(1.0, false);
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while heard() < 0.4 {
            assert!(std::time::Instant::now() < until, "{}", heard());
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(relay);
        feeder.join().unwrap();
    }

    #[test]
    fn inputs_add_up_in_one_mix_and_only_there() {
        let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
        let handle = mixer.handle();
        let level = Arc::new(Level::default());
        level.set(0.5, false);
        let (tx, rx) = audio_channel();
        let (_other, silent) = audio_channel();
        let inputs = vec![RelayInput::Fed(rx), RelayInput::Fed(silent)];
        let none = DeviceSelection::None;
        let (ids, fed) = connect(&handle, inputs, Vec::new(), none, &level).unwrap();
        assert_eq!((ids.len(), fed.len()), (2, 2));
        assert_eq!(handle.config().monitor.device, DeviceSelection::None);
        say(&handle, &fed[0], tx, 0.4);
        let loudest = loudest(&mut mixer);
        assert!((loudest[0] - 0.2).abs() < 0.02, "{loudest:?}");
        assert_eq!(loudest[1], 0.0);
    }

    #[test]
    fn the_level_is_not_for_what_is_heard_besides() {
        for (gain, expected) in [(0.0, 0.4), (0.5, 0.5)] {
            let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
            let handle = mixer.handle();
            let level = Arc::new(Level::default());
            level.set(gain, true);
            let (game, game_rx) = audio_channel();
            let (voice, voice_rx) = audio_channel();
            let inputs = vec![RelayInput::Fed(game_rx)];
            let besides = vec![RelayInput::Fed(voice_rx)];
            let none = DeviceSelection::None;
            let (_, fed) = connect(&handle, inputs, besides, none, &level).unwrap();
            say(&handle, &fed[0], game, 0.2);
            say(&handle, &fed[1], voice, 0.4);
            let heard = loudest(&mut mixer)[0];
            assert!((heard - expected).abs() < 0.03, "{heard} with {gain}");
        }
    }
}
