//! Where the sound of recordings goes.
//!
//! [`EngineOutput`] is a mixer of its own with one channel. The mixer of the user is not used: what plays there
//! would be a channel the user sees, it would be saved, and a recording or a stream would have it.

use crate::services::sentence;
use deck_audio::{
    AudioEngine, AudioError, Backend, ChannelConfig, ChannelId, DeviceList, DeviceSelection,
    Direction, Endpoint, EngineConfig, MixConfig, MixId, MixerConfig, MixerHandle, PushSource,
    PushSpec, SourceConfig, StreamState,
};
use deck_core::media::AudioFormat;
use deck_recorder::takes::{SOUND_RATE, SoundOut};
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Says on which of these devices it plays.
pub(super) type ChooseDevice = Arc<dyn Fn(&DeviceList) -> DeviceSelection + Send + Sync>;

/// How much sound waits in the output. A change of the volume is heard so much later, and a pause of the
/// player's thread as long as this is not heard.
const CAPACITY: Duration = Duration::from_millis(150);
/// How long the start waits for the device, so that the first sound is heard.
const START: Duration = Duration::from_millis(700);
/// How often the device is chosen again.
const LOOK: Duration = Duration::from_secs(1);
/// How long a device may be missing before the user hears of it.
const PATIENCE: Duration = Duration::from_millis(1500);

/// Opens an output with these devices. If that fails, there is one that only keeps time.
pub(super) fn open(backend: Box<dyn Backend>, device: ChooseDevice) -> Box<dyn SoundOut> {
    match EngineOutput::open(backend, device) {
        Ok(output) => Box::new(output),
        Err(error) => {
            log::warn!("recordings are played without sound: {error}");
            Box::new(SilentOutput::new(&format!(
                "Playing without sound: {error}"
            )))
        }
    }
}

/// Plays on a device of this computer. Without any device it still keeps time.
pub struct EngineOutput {
    // Before the engine, which it belongs to.
    source: PushSource,
    mixer: MixerHandle,
    channel: ChannelId,
    device: ChooseDevice,
    looked: Cell<Instant>,
    /// Since when nothing is heard.
    lost: Cell<Option<Instant>>,
    pushed: u64,
    /// What was given last, as the count never goes back.
    heard: Cell<u64>,
    /// Since when the mixer has taken everything, while the device still plays the rest.
    dry: Cell<Option<Instant>>,
    _engine: AudioEngine,
}

impl EngineOutput {
    fn open(backend: Box<dyn Backend>, device: ChooseDevice) -> Result<Self, AudioError> {
        let engine = AudioEngine::start_with(EngineConfig::default(), backend)?;
        let mixer = engine.handle();
        // Nothing is opened before the device is chosen: the default one may be the deck's own.
        mixer.apply_config(MixerConfig {
            monitor: MixConfig::default(),
            ..MixerConfig::default()
        })?;
        let source = SourceConfig::push("recording");
        let channel = mixer.add_channel(ChannelConfig::new("Recording", source))?;
        let source = mixer.push_source(channel, spec())?;
        let now = Instant::now();
        let this = Self {
            source,
            channel,
            device,
            looked: Cell::new(now),
            lost: Cell::new(Some(now)),
            pushed: 0,
            heard: Cell::new(0),
            dry: Cell::new(None),
            mixer,
            _engine: engine,
        };
        while now.elapsed() < START {
            this.look();
            if this.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(this)
    }

    fn state(&self) -> StreamState {
        self.mixer
            .stream_status(Endpoint::Mix(MixId::Monitor))
            .state
    }

    fn is_running(&self) -> bool {
        matches!(self.state(), StreamState::Running { .. })
    }

    /// Chooses the device, which may have changed.
    fn look(&self) {
        self.looked.set(Instant::now());
        let wanted = (self.device)(&self.mixer.devices());
        if self.mixer.config().monitor.device != wanted
            && let Err(error) = self.mixer.select_output(MixId::Monitor, wanted)
        {
            log::warn!("the output for recordings stays as it is: {error}");
        }
        self.lost.set(match self.is_running() {
            true => None,
            false => self.lost.get().or(Some(Instant::now())),
        });
    }

    /// How much of `pushed` was heard, if `waiting` frames are still in the mixer and the device is `latency`
    /// behind it.
    fn heard_at(&self, now: Instant, waiting: u64, latency: u64) -> u64 {
        let mut heard = self.pushed.saturating_sub(waiting + latency);
        if waiting == 0 && self.pushed > 0 {
            // The device goes on with what it has.
            let since = self.dry.get().unwrap_or(now);
            self.dry.set(Some(since));
            let passed = now.saturating_duration_since(since).as_secs_f64();
            heard += (passed * f64::from(SOUND_RATE)) as u64;
        } else {
            self.dry.set(None);
        }
        let heard = heard.min(self.pushed).max(self.heard.get());
        self.heard.set(heard);
        heard
    }
}

fn spec() -> PushSpec {
    PushSpec::fed(AudioFormat::STEREO_48K).with_capacity(CAPACITY)
}

impl SoundOut for EngineOutput {
    fn free(&self) -> usize {
        if self.looked.get().elapsed() >= LOOK {
            self.look();
        }
        self.source.free_frames()
    }

    fn push(&mut self, stereo: &[f32]) -> usize {
        let taken = self.source.push(stereo);
        self.pushed += taken as u64;
        taken
    }

    fn heard(&self) -> u64 {
        let status = self.mixer.stream_status(Endpoint::Mix(MixId::Monitor));
        let latency = AudioFormat::STEREO_48K.frames_in(status.latency) as u64;
        let waiting = self.source.buffered_frames() as u64;
        self.heard_at(Instant::now(), waiting, latency)
    }

    fn restart(&mut self) {
        // A new buffer takes the place of the old one, with what is in it.
        match self.mixer.push_source(self.channel, spec()) {
            Ok(source) => self.source = source,
            Err(error) => log::warn!("the output for recordings does not start over: {error}"),
        }
        self.pushed = 0;
        self.heard.set(0);
        self.dry.set(None);
    }

    fn problem(&self) -> Option<String> {
        if self.lost.get()?.elapsed() < PATIENCE {
            return None;
        }
        let mut outputs = self.mixer.devices();
        outputs
            .0
            .retain(|device| device.direction == Direction::Output);
        Some(match self.state() {
            StreamState::Running { .. } => return None,
            StreamState::Waiting(reason) => format!("Playing without sound. {}", sentence(&reason)),
            StreamState::Idle if outputs.0.is_empty() => {
                "No sound output found. Playing without sound.".to_owned()
            }
            StreamState::Idle => {
                "The only sound output is one of Rizzy Deck's own. Playing without sound."
                    .to_owned()
            }
        })
    }
}

/// How many frames a [`SilentOutput`] holds: 200 ms.
const HOLDS: u64 = SOUND_RATE as u64 / 5;

/// A sound output that only keeps time, for a computer without a device.
#[derive(Debug)]
pub struct SilentOutput {
    problem: String,
    pushed: u64,
    /// What was heard up to a moment. Since then time has passed.
    heard: (u64, Instant),
}

impl SilentOutput {
    /// `problem` says, for the user, why there is no sound.
    pub fn new(problem: &str) -> Self {
        Self {
            problem: sentence(problem),
            pushed: 0,
            heard: (0, Instant::now()),
        }
    }

    fn heard_at(&self, now: Instant) -> u64 {
        let (heard, since) = self.heard;
        let passed = now.saturating_duration_since(since);
        let passed = passed.as_nanos() * u128::from(SOUND_RATE) / Duration::from_secs(1).as_nanos();
        let passed = u64::try_from(passed).unwrap_or(u64::MAX);
        heard.saturating_add(passed).min(self.pushed)
    }

    fn push_at(&mut self, frames: u64, now: Instant) -> u64 {
        let heard = self.heard_at(now);
        // Time in which there was nothing to play is not caught up on. Otherwise the start stays, so that
        // rounding does not add up.
        if heard == self.pushed {
            self.heard = (heard, now);
        }
        let taken = frames.min(HOLDS.saturating_sub(self.pushed - heard));
        self.pushed += taken;
        taken
    }
}

impl SoundOut for SilentOutput {
    fn free(&self) -> usize {
        let waiting = self.pushed - self.heard_at(Instant::now());
        HOLDS.saturating_sub(waiting) as usize
    }

    fn push(&mut self, stereo: &[f32]) -> usize {
        self.push_at((stereo.len() / 2) as u64, Instant::now()) as usize
    }

    fn heard(&self) -> u64 {
        self.heard_at(Instant::now())
    }

    fn restart(&mut self) {
        self.pushed = 0;
        self.heard = (0, Instant::now());
    }

    fn problem(&self) -> Option<String> {
        Some(self.problem.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_audio::NullBackend;

    #[test]
    fn without_a_device_time_goes_on_as_far_as_there_is_sound() {
        let mut out = SilentOutput::new("no sound output found");
        assert_eq!(out.problem().unwrap(), "No sound output found.");
        let start = out.heard.1;
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(out.push_at(20_000, start), HOLDS);
        assert_eq!(out.push_at(20_000, after(100)), 4800);
        assert_eq!(out.heard_at(after(150)), 7200);
        assert_eq!(out.heard_at(after(5000)), 14_400);
        // What comes after a gap is heard from then on.
        assert_eq!(out.push_at(480, after(5000)), 480);
        assert_eq!(out.heard_at(after(5005)), 14_640);
        out.restart();
        assert_eq!(out.heard(), 0);
    }

    #[test]
    fn without_a_device_the_engine_keeps_time_and_says_so() {
        let device: ChooseDevice = Arc::new(|devices| {
            assert!(devices.0.is_empty());
            DeviceSelection::None
        });
        let mut out = EngineOutput::open(Box::new(NullBackend), device).unwrap();
        assert_eq!((out.heard(), out.problem()), (0, None));
        out.restart();
        let start = Instant::now();
        let mut pushed = 0;
        let mut last = 0;
        // A quarter of a second, as fast as it is taken.
        while out.heard() < 12_000 {
            let frames = out.free().min(12_000 - pushed);
            pushed += out.push(&vec![0.1; 2 * frames]);
            assert!(out.heard() >= last && out.heard() <= pushed as u64);
            last = out.heard();
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{last} of {pushed}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(start.elapsed() >= Duration::from_millis(200));
        out.restart();
        assert_eq!(out.heard(), 0);
        std::thread::sleep(PATIENCE.saturating_sub(start.elapsed()));
        out.look();
        let problem = out.problem().unwrap();
        assert_eq!(problem, "No sound output found. Playing without sound.");
    }

    #[test]
    fn what_the_device_still_has_is_heard_in_its_time() {
        let device: ChooseDevice = Arc::new(|_| DeviceSelection::None);
        let mut out = EngineOutput::open(Box::new(NullBackend), device).unwrap();
        out.pushed = 9600;
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(out.heard_at(start, 4800, 960), 3840);
        // The latency grew: the count stands still.
        assert_eq!(out.heard_at(after(5), 4560, 1920), 3840);
        assert_eq!(out.heard_at(after(100), 0, 960), 8640);
        assert_eq!(out.heard_at(after(110), 0, 960), 9120);
        assert_eq!(out.heard_at(after(500), 0, 960), 9600);
    }
}
