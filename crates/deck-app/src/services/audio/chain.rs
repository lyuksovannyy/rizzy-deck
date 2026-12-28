//! Effect chains in the mixer.

use deck_audio::{ChannelId, MixId, Processor};
use deck_dsp::{Chain, ChainHandle, ChainSlot, ProcessSpec, SpectrumAnalyzer};
use deck_soundboard::Renderer;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Where an effect chain sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChainTarget {
    /// In a channel, before its faders, so every mix gets the effect.
    Channel(ChannelId),
    /// Before the master fader of a mix.
    Mix(MixId),
}

impl ChainTarget {
    fn order(self) -> (u8, u64) {
        match self {
            Self::Channel(id) => (0, id.0),
            Self::Mix(MixId::Monitor) => (1, 0),
            Self::Mix(MixId::Stream) => (1, 1),
            Self::Mix(MixId::Microphone) => (1, 2),
        }
    }
}

impl Ord for ChainTarget {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order().cmp(&other.order())
    }
}

impl PartialOrd for ChainTarget {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A chain in the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct StoredChain {
    pub enabled: bool,
    pub effects: Vec<ChainSlot>,
}

impl Default for StoredChain {
    fn default() -> Self {
        Self {
            enabled: true,
            effects: Vec::new(),
        }
    }
}

impl StoredChain {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the two do the same to a sound: what is switched off does nothing.
    pub fn sounds_like(&self, other: &Self) -> bool {
        let active = |chain: &Self| -> Vec<ChainSlot> {
            let slots = chain.effects.iter().filter(|slot| !slot.bypassed);
            slots.filter(|_| chain.enabled).cloned().collect()
        };
        active(self) == active(other)
    }
}

/// The analyzer of a chain, lent to whoever draws it.
pub(super) type SharedAnalyzer = Arc<Mutex<Option<SpectrumAnalyzer>>>;

/// The editing side of a chain that is in the mixer, or will be.
pub(super) struct Entry {
    pub handle: ChainHandle,
    /// The same effects for what the user hears, in a [split](deck_audio::SourceConfig::is_split)
    /// channel. `handle` has those for the others there, and the readings come from it.
    twin: Option<ChainHandle>,
    pub analyzer: SharedAnalyzer,
    /// Whether the mixer that runs now has the other side.
    pub attached: bool,
    /// Whether the chain ends a while after its input: see [`Silencer`].
    pub rests: Arc<AtomicBool>,
}

impl Entry {
    /// A chain that does not run yet.
    pub fn new(stored: &StoredChain, spec: ProcessSpec) -> Self {
        let (_, mut handle) = Chain::new(spec);
        if let Err(error) = handle.replace_all(&stored.effects) {
            log::error!("the effects of a channel could not be restored: {error}");
        }
        handle.set_enabled(stored.enabled);
        Self {
            handle,
            twin: None,
            analyzer: Arc::default(),
            attached: false,
            rests: Arc::default(),
        }
    }

    pub fn stored(&self) -> StoredChain {
        StoredChain {
            enabled: self.handle.is_enabled(),
            effects: self.handle.slots(),
        }
    }

    /// The side that goes into the mixer. An earlier one no longer hears from this entry.
    pub fn processor(&mut self, spec: ProcessSpec, soundboard: Option<Renderer>) -> ChainProcessor {
        let chain = self.handle.rebuild(spec);
        *super::lock(&self.analyzer) = self.handle.take_spectrum();
        ChainProcessor::new(chain, soundboard, self.rests.clone())
    }

    /// The same for a split channel: the effects for what the user hears. [`Self::processor`] has those
    /// for the others.
    pub fn twin_processor(
        &mut self,
        spec: ProcessSpec,
        soundboard: Option<Renderer>,
    ) -> ChainProcessor {
        let mut twin = Chain::new(spec).1;
        twin.follow(&self.handle);
        let chain = twin.rebuild(spec);
        self.twin = Some(twin);
        ChainProcessor::new(chain, soundboard, self.rests.clone())
    }

    /// Hands an edit of `handle` to the other side. Call it after each one.
    pub fn follow(&mut self) {
        if let Some(twin) = &mut self.twin {
            twin.follow(&self.handle);
        }
    }

    /// See [`ChainHandle::maintain`].
    pub fn maintain(&mut self) {
        self.handle.maintain();
        if let Some(twin) = &mut self.twin {
            twin.maintain();
        }
    }
}

/// What is quieter than this, about -80 dB, is no sound.
const SILENCE: f32 = 1e-4;
/// How long the input is silent before the chain is faded out.
const REST_AFTER: f32 = 3.0;
/// How long that takes, in seconds. The echo of a cathedral may still sound.
const FADE_OUT: f32 = 0.5;
/// The same for the way back, which must not cost the beginning of a sound.
const FADE_IN: f32 = 0.02;

/// Ends a chain some time after its input. Some voices, such as Radio, have a noise of their own: in the
/// channel of a game it would be heard for the whole day, and keep the outputs of the mixer awake.
struct Silencer {
    /// Whether it does that. Without it the chain is heard always.
    is_on: Arc<AtomicBool>,
    /// For how many frames the input has been silent.
    silent: usize,
    /// How loud the chain is.
    gain: f32,
}

impl Silencer {
    /// Runs the chain, or lets it rest.
    fn process(&mut self, chain: &mut Chain, samples: &mut [f32], channels: u16, rate: u32) {
        let is_on = self.is_on.load(Ordering::Relaxed);
        let channels = usize::from(channels.max(1));
        let is_silent = is_on && samples.iter().all(|sample| sample.abs() < SILENCE);
        self.silent = match is_silent {
            true => self.silent.saturating_add(samples.len() / channels),
            false => 0,
        };
        let rate = rate as f32;
        let rests = self.silent as f32 >= REST_AFTER * rate;
        if rests && self.gain == 0.0 {
            chain.rest(samples);
            return;
        }
        chain.process(samples);
        let (to, time) = match rests {
            true => (0.0, FADE_OUT),
            false => (1.0, FADE_IN),
        };
        if self.gain == to {
            return;
        }
        let step = 1.0 / (time * rate);
        for frame in samples.chunks_mut(channels) {
            self.gain += (to - self.gain).clamp(-step, step);
            frame.iter_mut().for_each(|sample| *sample *= self.gain);
        }
    }
}

/// Runs a [`Chain`] as a processor of the mixer. In the channels of the soundboard it makes the
/// sound, too: a channel is processed in every block even if nobody pushes audio into it.
pub(super) struct ChainProcessor {
    chain: Chain,
    silencer: Silencer,
    soundboard: Option<Renderer>,
    sample_rate: u32,
    channels: u16,
}

impl ChainProcessor {
    fn new(chain: Chain, soundboard: Option<Renderer>, rests: Arc<AtomicBool>) -> Self {
        Self {
            silencer: Silencer {
                is_on: rests,
                silent: 0,
                gain: 1.0,
            },
            sample_rate: chain.spec().sample_rate,
            channels: 2,
            chain,
            soundboard,
        }
    }
}

thread_local! {
    /// Whether this thread has made the one-time allocations of the noise suppressor.
    static WARM: Cell<bool> = const { Cell::new(false) };
}

impl Processor for ChainProcessor {
    fn prepare(&mut self, sample_rate: u32, channels: u16, _: usize) {
        // The chain was made for the format of this mixer and takes blocks of any length.
        debug_assert_eq!(self.chain.spec().sample_rate, sample_rate);
        self.sample_rate = sample_rate;
        self.channels = channels;
    }

    fn process(&mut self, samples: &mut [f32]) {
        if !WARM.replace(true) {
            // Allocates, but only in the first block of a mixer thread; see its documentation.
            deck_dsp::warm_up_audio_thread();
        }
        if let Some(soundboard) = &mut self.soundboard {
            soundboard.render(samples, self.channels, self.sample_rate);
        }
        (self.silencer).process(&mut self.chain, samples, self.channels, self.sample_rate);
    }

    fn is_active(&self) -> bool {
        self.soundboard.as_ref().is_some_and(Renderer::is_playing)
    }

    fn latency_samples(&self) -> usize {
        self.chain.latency_samples()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_soundboard::{PlayRequest, Player, PlayerConfig, SoundId, Target};

    /// Radio, whose noise goes on without a sound.
    fn radio() -> StoredChain {
        let mut presets = deck_dsp::voice_presets().into_iter();
        let radio = presets.find(|preset| preset.name == "Radio").unwrap();
        StoredChain {
            enabled: true,
            effects: radio.effects,
        }
    }

    /// The loudest sample of each tenth of a second of `input`, behind the chain.
    fn levels(processor: &mut ChainProcessor, tenths: usize, input: f32) -> Vec<f32> {
        let mut seed = 1u32;
        let mut tenth = || {
            let mut highest = 0f32;
            for _ in 0..20 {
                let mut block = [0.0; 480];
                for sample in &mut block {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *sample = seed as i32 as f32 / 2f32.powi(31) * input;
                }
                processor.process(&mut block);
                highest = block.iter().fold(highest, |high, x| high.max(x.abs()));
            }
            highest
        };
        (0..tenths).map(|_| tenth()).collect()
    }

    #[test]
    fn the_noise_of_a_voice_ends_after_the_sound() {
        let spec = super::super::spec_for(deck_audio::EngineConfig::default().format);
        let mut entry = Entry::new(&radio(), spec);
        let mut processor = entry.processor(spec, None);
        processor.prepare(48_000, 2, 240);
        let noise = levels(&mut processor, 60, 0.0);
        assert!(noise[50..].iter().all(|level| *level > SILENCE), "a noise");

        entry.rests.store(true, Ordering::Relaxed);
        let ends = levels(&mut processor, 40, 0.0);
        assert!(ends[..29].iter().all(|level| *level > SILENCE), "{ends:?}");
        assert!(ends[36..].iter().all(|level| *level == 0.0), "{ends:?}");
        let sound = levels(&mut processor, 2, 0.3);
        assert!(sound.iter().all(|level| *level > 0.05), "{sound:?}");
        // It is still quiet between two sounds.
        assert!(levels(&mut processor, 25, 0.0)[24] > SILENCE);
        levels(&mut processor, 40, 0.0);
        // On a microphone it sounds as ever.
        entry.rests.store(false, Ordering::Relaxed);
        assert!(levels(&mut processor, 60, 0.0)[59] > SILENCE);
    }

    #[test]
    fn a_sound_that_starts_with_silence_is_active() {
        const RATE: u32 = 48_000;
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("silence.wav");
        // A tenth of a second in mono with 16 bits.
        let data = vec![0u8; RATE as usize / 10 * 2];
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u16, 1].map(u16::to_le_bytes).concat());
        wav.extend([RATE, RATE * 2].map(u32::to_le_bytes).concat());
        wav.extend([2u16, 16].map(u16::to_le_bytes).concat());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(&file, wav).unwrap();

        let player = Player::new(PlayerConfig::default()).unwrap();
        let spec = super::super::spec_for(deck_audio::EngineConfig::default().format);
        let mut entry = Entry::new(&StoredChain::default(), spec);
        let mut processor = entry.processor(spec, Some(player.renderer(Target::Monitor)));
        processor.prepare(RATE, 2, 240);
        let mut block = [0.0; 480];
        processor.process(&mut block);
        assert!(!processor.is_active());
        player.load(&file).unwrap();
        player
            .play(&PlayRequest::new(SoundId::new("s"), &file))
            .unwrap();
        processor.process(&mut block);
        assert!(processor.is_active());
        for _ in 0..30 {
            processor.process(&mut block);
        }
        assert!(!processor.is_active(), "it is over");
    }
}
