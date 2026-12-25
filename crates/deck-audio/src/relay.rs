//! Carrying sound from some inputs to one output, next to the mixer.
//!
//! A [`Relay`] is a small engine of its own. What it carries does not pass the mixer, so it neither
//! waits for the mixer nor stops with it, except for a sound the mixer itself makes.

use crate::config::{ChannelConfig, ChannelId, MixId, MixerConfig, SendConfig, SourceConfig};
use crate::device::{Backend, DeviceSelection};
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

/// Applies a [`Level`]. A change takes some milliseconds, so that it does not click.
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
    inputs: Vec<ChannelId>,
    stop: Arc<AtomicBool>,
    feeders: Vec<JoinHandle<()>>,
}

impl Relay {
    /// Starts a relay. With [`DeviceSelection::None`] as the output it only measures.
    pub fn start(
        backend: Box<dyn Backend>,
        inputs: Vec<RelayInput>,
        output: DeviceSelection,
    ) -> Result<Self, AudioError> {
        let engine = AudioEngine::start_with(EngineConfig::default(), backend)?;
        let mixer = engine.handle();
        let level = Arc::new(Level::default());
        level.set(1.0, false);
        // A mixer that nobody hears opens its inputs only to measure them.
        mixer.set_metering(output == DeviceSelection::None);
        let (inputs, fed) = connect(&mixer, inputs, output, &level)?;
        let mut relay = Self {
            engine,
            level,
            inputs,
            stop: Arc::default(),
            feeders: Vec::new(),
        };
        for (id, rx) in fed {
            let (mixer, stop) = (mixer.clone(), relay.stop.clone());
            let feeder = std::thread::Builder::new().name("audio-relay".to_owned());
            let feeder = feeder.spawn(move || feed(&mixer, id, &rx, &stop))?;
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

    /// What it plays, or what it hears if it only measures. Silence without [`Self::set_metering`].
    pub fn meter(&self) -> Meter {
        self.engine.handle().meters().monitor
    }

    /// Why nothing is carried at the moment, for the user: a device is missing or cannot be opened.
    pub fn problem(&self) -> Option<String> {
        let mixer = self.engine.handle();
        let inputs = self.inputs.iter().map(|id| Endpoint::Channel(*id));
        let mut ends = inputs.chain([Endpoint::Mix(MixId::Monitor)]);
        ends.find_map(|end| match mixer.stream_status(end).state {
            StreamState::Waiting(reason) => Some(reason),
            _ => None,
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
    output: DeviceSelection,
    level: &Arc<Level>,
) -> Result<(Vec<ChannelId>, Fed), AudioError> {
    // Nothing is to be played on the default output before the right one is chosen.
    let mut config = MixerConfig::default();
    config.monitor.device = output;
    mixer.apply_config(config)?;
    let leveler = Leveler::new(level.clone());
    mixer.set_mix_processor(MixId::Monitor, Some(Box::new(leveler)))?;
    let mut ids = Vec::new();
    let mut fed = Vec::new();
    for input in inputs {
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
        let id = mixer.add_channel(channel)?;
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
    use deck_core::media::{AudioChunk, AudioFormat, audio_channel};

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

    #[test]
    fn inputs_add_up_in_one_mix_and_only_there() {
        let mut mixer = OfflineMixer::new(EngineConfig::default()).unwrap();
        let handle = mixer.handle();
        let level = Arc::new(Level::default());
        level.set(0.5, false);
        let (tx, rx) = audio_channel();
        let (_other, silent) = audio_channel();
        let inputs = vec![RelayInput::Fed(rx), RelayInput::Fed(silent)];
        let (ids, fed) = connect(&handle, inputs, DeviceSelection::None, &level).unwrap();
        assert_eq!((ids.len(), fed.len()), (2, 2));
        let config = handle.config();
        assert_eq!(config.monitor.device, DeviceSelection::None);

        // Mono at another rate, as a program may play.
        let format = AudioFormat {
            sample_rate: 44_100,
            channels: 1,
        };
        let samples = vec![0.4; 4_410];
        tx.send(AudioChunk::new(format, samples, Duration::ZERO).unwrap())
            .unwrap();
        drop(tx);
        let (id, rx) = &fed[0];
        feed(&handle, *id, rx, &AtomicBool::new(false));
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
        assert!((loudest[0] - 0.2).abs() < 0.02, "{loudest:?}");
        assert_eq!(loudest[1], 0.0);
    }
}
