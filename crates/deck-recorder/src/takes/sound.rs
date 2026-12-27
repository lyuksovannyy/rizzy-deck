//! The sound of a take: where it is played, and what is done to each before that.
//!
//! # The same in the player and in the file
//!
//! [`SoundChain`] is what both use. It has fixed settings, and nothing in it goes on learning. So wherever somebody
//! begins, he lets it hear the sound from [`RUN_IN`] before without listening, and from then on it does the same as if
//! it had run from the start. The network that takes out noise works on blocks of 10 ms. These are always the same
//! ones, counted from the start of the take ([`run_in_from`]). That network never forgets all of what it has heard: two
//! runs that began at different times differ by about 40 dB less than a voice, however long they run.
//!
//! What it does comes out later than it goes in ([`SoundChain::latency`]). Whoever uses it gives it the sound so much
//! earlier, so that it stays with the pictures.

use super::edit::{Fades, SoundEdit, gain};
use deck_dsp::{CompressorParams, Detection, Effect, EffectConfig, NoiseSuppressionParams};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Samples per second of everything here.
pub const SOUND_RATE: u32 = 48_000;

/// Where a player sends its mix: interleaved left and right at [`SOUND_RATE`]. It is also the clock of
/// the player, so one without a device has to count time by itself.
pub trait SoundOut: Send {
    /// How many frames it takes now.
    fn free(&self) -> usize;

    /// Takes as many frames of `stereo` as fit, and returns how many.
    fn push(&mut self, stereo: &[f32]) -> usize;

    /// How many of the pushed frames have reached the ear since the last [`Self::restart`]. It never goes
    /// back, and stands still when there is nothing left to play.
    fn heard(&self) -> u64;

    /// Drops what was not heard yet, and counts from zero. A player does it when it pauses or seeks.
    fn restart(&mut self);

    /// Why nothing is heard, for the user, if that is so.
    fn problem(&self) -> Option<String>;
}

/// Opens a sound output, on the thread of the player. It always gives one: without a device, one that only
/// keeps time and has a [`SoundOut::problem`].
pub type SoundMaker = Arc<dyn Fn() -> Box<dyn SoundOut> + Send + Sync>;

/// Over how many frames a volume changes, so that it does not click: 10 ms.
pub(super) const RAMP: u32 = SOUND_RATE / 100;

/// The frame that is heard at this time, counted from the start of the take.
pub(super) fn frame_at(time: Duration) -> u64 {
    // Times are rounded down to a nanosecond, so a frame seems to lie just before its true start.
    let frames = (time.as_nanos() + 1) * u128::from(SOUND_RATE) / 1_000_000_000;
    u64::try_from(frames).unwrap_or(u64::MAX)
}

/// When a frame is heard.
pub(super) fn time_of(frame: u64) -> Duration {
    let nanos = u128::from(frame) * 1_000_000_000 / u128::from(SOUND_RATE);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// A factor that moves to another one over [`RAMP`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Ramp {
    now: f32,
    target: f32,
    step: f32,
}

impl Ramp {
    pub fn new(gain: f32) -> Self {
        Self {
            now: gain,
            target: gain,
            step: 0.0,
        }
    }

    pub fn set(&mut self, gain: f32) {
        if gain != self.target {
            self.target = gain;
            self.step = (gain - self.now) / RAMP as f32;
        }
    }

    /// The factor for the next frame.
    pub fn next(&mut self) -> f32 {
        if self.now != self.target {
            self.now += self.step;
            // Past it, or as close as rounding allows.
            if (self.target - self.now) * self.step <= 0.0 {
                self.now = self.target;
            }
        }
        self.now
    }
}

/// How many frames a chain hears before what it does is listened to; see the [module](self).
pub(super) const RUN_IN: u64 = 2 * SOUND_RATE as u64;
/// The same for one that only limits what is too loud, which it forgets within a fifth of a second.
const RUN_IN_LIMITER: u64 = SOUND_RATE as u64 / 4;
/// The frames that the network against noise takes at once, which is also what is processed at once.
pub(super) const CHAIN_BLOCK: usize = SOUND_RATE as usize / 100;

/// Where a sound has to begin so that what is heard from `start` on is the same as if it had run all the time: a
/// block of the take that is `run_in` frames earlier.
pub(super) fn run_in_from(start: u64, run_in: u64) -> u64 {
    let block = CHAIN_BLOCK as u64;
    start.saturating_sub(run_in) / block * block
}

/// The network against noise, with all that it can do and without its gate, which would cut words off.
fn against_noise() -> EffectConfig {
    EffectConfig::NoiseSuppression(NoiseSuppressionParams {
        strength: 100.0,
        voice_threshold: 0.0,
        ..NoiseSuppressionParams::default()
    })
}

/// Of three decibels between soft and loud one is left, and a voice at a usual level stays about as loud as it is. It
/// is no automatic gain: that would go on learning for many seconds.
fn evener() -> EffectConfig {
    EffectConfig::Compressor(CompressorParams {
        threshold_db: -36.0,
        ratio: 3.0,
        knee_db: 12.0,
        attack_ms: 10.0,
        release_ms: 250.0,
        makeup_db: 12.0,
        lookahead_ms: 0.0,
        sidechain_hz: 80.0,
        detection: Detection::Rms,
        mix: 100.0,
    })
}

/// Everything that is done to one sound, for the player and for saving alike: first the noise goes, then soft and loud
/// come closer, and then comes the volume. What got too loud by that is turned down for a moment.
pub struct SoundChain {
    edit: SoundEdit,
    effects: Vec<Box<dyn Effect>>,
    latency: usize,
    volume: Ramp,
    limiter: Limiter,
}

impl fmt::Debug for SoundChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SoundChain")
            .field("edit", &self.edit)
            .field("latency", &self.latency)
            .finish_non_exhaustive()
    }
}

impl SoundChain {
    /// With these changes.
    pub fn new(edit: SoundEdit) -> Self {
        let wanted = [
            edit.reduce_noise.then(against_noise),
            edit.even_volume.then(evener),
        ];
        let make = |config: EffectConfig| {
            let mut effect = config.build();
            effect.prepare(SOUND_RATE, 2, CHAIN_BLOCK);
            effect
        };
        let effects: Vec<_> = wanted.into_iter().flatten().map(make).collect();
        Self {
            edit,
            latency: effects.iter().map(|effect| effect.latency_samples()).sum(),
            effects,
            volume: Ramp::new(gain(edit.volume_db)),
            limiter: Limiter::default(),
        }
    }

    /// Another volume from now on. It gets there within 10 ms. False if the effects are others, for which a new chain
    /// has to be made: it has to hear some of the sound first.
    pub fn set(&mut self, edit: SoundEdit) -> bool {
        let effects = |edit: SoundEdit| (edit.reduce_noise, edit.even_volume);
        if effects(edit) != effects(self.edit) {
            return false;
        }
        self.edit = edit;
        self.volume.set(gain(edit.volume_db));
        true
    }

    /// The changes that it makes.
    pub(super) fn edit(&self) -> SoundEdit {
        self.edit
    }

    /// How many frames later a sound comes out than it goes in.
    pub fn latency(&self) -> usize {
        self.latency
    }

    /// [`Self::latency`] of a chain with these changes.
    pub(super) fn latency_of(edit: SoundEdit) -> usize {
        /// That of the network against noise at [`SOUND_RATE`]: two of its blocks. Making one to ask it takes long.
        const AGAINST_NOISE: usize = 2 * CHAIN_BLOCK - 1;
        if edit.reduce_noise { AGAINST_NOISE } else { 0 }
    }

    /// How many frames it has to hear before what comes out is right.
    pub(super) fn run_in(edit: SoundEdit) -> u64 {
        if edit.reduce_noise || edit.even_volume {
            RUN_IN
        } else if edit.volume_db > 0.0 {
            RUN_IN_LIMITER
        } else {
            0
        }
    }

    /// Changes interleaved left and right samples at [`SOUND_RATE`]. It never allocates, apart from the first block of
    /// a chain that takes out noise ([`deck_dsp::warm_up_audio_thread`]).
    pub fn process(&mut self, stereo: &mut [f32]) {
        for effect in &mut self.effects {
            effect.process(stereo);
        }
        for frame in stereo.chunks_mut(2) {
            let gain = self.volume.next();
            for sample in frame {
                *sample *= gain;
            }
        }
        // What nobody has changed may be as loud as it is.
        if !self.edit.is_none() || self.limiter.gain < 1.0 {
            self.limiter.process(stereo);
        }
    }
}

/// Lets a sound fade in and out, whose first frame this is.
pub(super) fn fade_sound(fades: Fades, first: u64, stereo: &mut [f32]) {
    if fades.is_none() {
        return;
    }
    for (n, frame) in stereo.chunks_mut(2).enumerate() {
        let fade = fades.at((first + n as u64) as f64 / f64::from(SOUND_RATE));
        for sample in frame {
            *sample *= fade;
        }
    }
}

/// Turns down what would be too loud, at once, and up again within a fifth of a second.
#[derive(Debug)]
pub(super) struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    /// The loudest sample that comes out.
    pub const PEAK: f32 = 0.98;

    pub fn process(&mut self, stereo: &mut [f32]) {
        for frame in stereo.chunks_mut(2) {
            let peak = frame
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            self.gain = (self.gain + 5.0 / SOUND_RATE as f32).min(1.0);
            if peak * self.gain > Self::PEAK {
                self.gain = Self::PEAK / peak;
            }
            for sample in frame {
                *sample *= self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::SILENT_DB;

    #[test]
    fn the_volume() {
        let mut samples = [0.5, -0.5];
        let mut chain = SoundChain::new(SoundEdit::default());
        chain.process(&mut samples);
        assert_eq!(samples, [0.5, -0.5]);
        assert!(chain.set(SoundEdit {
            volume_db: SILENT_DB,
            ..SoundEdit::default()
        }));
        // It goes down over 10 ms, without a jump.
        let mut samples = vec![0.5; 2 * RAMP as usize + 2];
        chain.process(&mut samples);
        let jump = 0.5 / RAMP as f32 + 1e-4;
        assert!(samples[0] > 0.5 - jump);
        assert!(samples.chunks(2).all(|frame| frame[0] == frame[1]));
        assert!(samples.windows(3).all(|s| (s[0] - s[2]).abs() < jump));
        assert_eq!(samples[2 * RAMP as usize..], [0.0, 0.0]);
    }

    /// Something like a voice in a room with a fan: syllables of a buzz, some of them loud and some soft, over a low
    /// rushing. It is the same at the same frame, whoever asks.
    fn speech(frames: std::ops::Range<u64>, noise: f32) -> Vec<f32> {
        let mut low = 0.0_f32;
        let warm = frames.start.saturating_sub(2000);
        let mut out = Vec::new();
        for frame in warm..frames.end {
            // A number that looks like chance.
            let mut seed = frame.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            seed ^= seed >> 31;
            seed = seed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let chance = (seed >> 40) as f32 / (1 << 23) as f32 - 1.0;
            low += 0.05 * (chance - low);
            if frame < frames.start {
                continue;
            }
            let t = frame as f64 / f64::from(SOUND_RATE);
            let buzz: f64 = (1..20)
                .map(|n| (std::f64::consts::TAU * 130.0 * f64::from(n) * t).sin() / f64::from(n))
                .sum();
            let syllable = (std::f64::consts::PI * 3.0 * t).sin().powi(2);
            let is_soft = (t as u64 / 2) % 2 == 1;
            let loud = if is_soft { 0.02 } else { 0.25 };
            let sample = (buzz * syllable * loud) as f32 + low * noise;
            out.extend([sample, sample * 0.8]);
        }
        out
    }

    fn level(stereo: &[f32]) -> f32 {
        let sum: f32 = stereo.iter().map(|sample| sample * sample).sum();
        10.0 * (sum / stereo.len() as f32).max(1e-12).log10()
    }

    const NOISE: SoundEdit = SoundEdit {
        volume_db: 0.0,
        reduce_noise: true,
        even_volume: false,
    };
    const EVEN: SoundEdit = SoundEdit {
        volume_db: 0.0,
        reduce_noise: false,
        even_volume: true,
    };

    /// All of a sound of so many seconds, with what comes later than it went in put back into its place.
    fn whole(edit: SoundEdit, seconds: u64, noise: f32) -> Vec<f32> {
        heard_from(edit, 0, seconds * 48_000, noise)
    }

    /// The same from a frame on, as a player does it after going there.
    fn heard_from(edit: SoundEdit, start: u64, frames: u64, noise: f32) -> Vec<f32> {
        let mut chain = SoundChain::new(edit);
        let input = start + chain.latency() as u64;
        let from = run_in_from(input, SoundChain::run_in(edit));
        let mut stereo = speech(from..input + frames, noise);
        for block in stereo.chunks_mut(2 * 777) {
            chain.process(block);
        }
        stereo.split_off(2 * (input - from) as usize)
    }

    #[test]
    fn noise_goes_and_the_voice_stays_in_its_time() {
        let raw = speech(0..6 * 48_000, 0.0);
        // Only the noise.
        let quiet = whole(NOISE, 6, 0.3);
        let voice = whole(NOISE, 6, 0.0);
        let mut chain = SoundChain::new(NOISE);
        assert_eq!(chain.latency(), SoundChain::latency_of(NOISE));
        assert_eq!(
            SoundChain::new(EVEN).latency(),
            SoundChain::latency_of(EVEN)
        );
        let mut noise: Vec<f32> = speech(0..6 * 48_000, 0.3);
        noise.iter_mut().zip(&raw).for_each(|(a, b)| *a -= b);
        let before = level(&noise[4 * 48_000..]);
        noise.chunks_mut(960).for_each(|block| chain.process(block));
        let after = level(&noise[4 * 48_000..]);
        assert!(after < before - 20.0, "from {before} to {after} dB");
        // It is not later than it was: nowhere else is it as much the same.
        let alike = |by: i64| {
            let place = |n: i64| 2 * (48_000 + n) as usize;
            let a = &quiet[place(0)..place(96_000)];
            let b = &raw[place(by)..place(96_000 + by)];
            a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>()
        };
        let best = (-200..200).max_by(|a, b| alike(*a).total_cmp(&alike(*b)));
        assert!(best.unwrap().abs() <= 24, "it is off by {best:?} frames");
        assert!(level(&voice[..4 * 48_000]) > level(&raw[..4 * 48_000]) - 6.0);
    }

    #[test]
    fn soft_and_loud_come_closer() {
        let (raw, even) = (speech(0..8 * 48_000, 0.0), whole(EVEN, 8, 0.0));
        // Two seconds are loud, then two are soft.
        let part = |all: &[f32], second: usize| level(&all[second * 96_000..(second + 2) * 96_000]);
        let far = |all: &[f32]| part(all, 0) - part(all, 2);
        assert!(far(&raw) > 20.0, "{}", far(&raw));
        assert!(
            far(&even) < 0.6 * far(&raw),
            "{} and {}",
            far(&raw),
            far(&even)
        );
        assert!(
            part(&even, 2) > part(&raw, 2) + 3.0,
            "soft parts are louder"
        );
        assert!(part(&even, 0) < part(&raw, 0), "loud ones are softer");
        assert!(
            even.iter()
                .all(|sample| sample.abs() <= Limiter::PEAK + 1e-5)
        );
    }

    /// Wherever a player goes, it sounds as in the file, which was made in one go.
    #[test]
    fn after_a_run_in_it_is_the_same_as_from_the_start() {
        let all = SoundEdit {
            volume_db: 9.0,
            reduce_noise: true,
            even_volume: true,
        };
        for edit in [NOISE, EVEN, all] {
            let file = whole(edit, 12, 0.2);
            let all = level(&file);
            for start in [96_000, 200_001, 333_333, 480_000] {
                let player = heard_from(edit, start, 48_000, 0.2);
                let file = &file[2 * start as usize..][..player.len()];
                let apart: Vec<f32> = player.iter().zip(file).map(|(a, b)| a - b).collect();
                let apart = level(&apart);
                println!("{edit:?} from {start}: {all:.1} dB, {apart:.1} dB apart");
                // The network never quite forgets, but nobody hears that below a voice.
                let least = if edit.reduce_noise { 30.0 } else { 60.0 };
                assert!(apart < all - least, "{edit:?} from {start}: {all}, {apart}");
            }
        }
    }

    #[test]
    fn other_effects_need_another_chain() {
        let mut chain = SoundChain::new(EVEN);
        assert!(!chain.set(NOISE) && !chain.set(SoundEdit::default()));
        assert!(chain.set(SoundEdit {
            volume_db: -3.0,
            ..EVEN
        }));
        // What was made louder is never too loud, and what is as recorded stays.
        let mut loud = [0.9; 960];
        SoundChain::new(SoundEdit {
            volume_db: 12.0,
            ..SoundEdit::default()
        })
        .process(&mut loud);
        assert!(loud.iter().all(|sample| *sample <= Limiter::PEAK + 1e-5));
        let mut full = [1.0; 960];
        SoundChain::new(SoundEdit::default()).process(&mut full);
        assert_eq!(full, [1.0; 960]);
    }

    #[test]
    fn a_fade_goes_by_the_frame() {
        let edit = crate::takes::Edit {
            start_ms: 1000,
            fade_in_ms: 1000,
            fade_out_ms: 500,
            ..Default::default()
        };
        let fades = edit.fades(Duration::from_secs(4));
        let mut stereo = vec![1.0; 2 * 4 * 48_000];
        // Whether at once or in blocks.
        for (n, block) in stereo.chunks_mut(2 * 1000).enumerate() {
            fade_sound(fades, 1000 * n as u64, block);
        }
        let at = |ms: usize| stereo[2 * 48 * ms];
        let found = [0, 1000, 1250, 2000, 3500, 3750].map(at);
        assert_eq!(found, [0.0, 0.0, 0.25, 1.0, 1.0, 0.5]);
        assert!(stereo.windows(3).all(|s| (s[0] - s[2]).abs() < 1e-4));
    }

    #[test]
    fn the_limiter_leaves_soft_sounds_alone() {
        let mut limiter = Limiter::default();
        let mut soft = [0.9, -0.5, 0.1, 0.0];
        limiter.process(&mut soft);
        assert_eq!(soft, [0.9, -0.5, 0.1, 0.0]);
        let mut loud = vec![3.0; 9600];
        limiter.process(&mut loud);
        assert!(loud.iter().all(|s| *s <= Limiter::PEAK + 1e-5 && *s > 0.9));
        let mut after = vec![0.5; 2 * SOUND_RATE as usize];
        limiter.process(&mut after);
        assert!(after[0] < 0.2 && after.ends_with(&[0.5, 0.5]));
    }

    #[test]
    fn frames_and_times() {
        for frame in [0, 1, 7, 799, 800, 47_999, 48_000, 172_800_001] {
            assert_eq!(frame_at(time_of(frame)), frame);
        }
        assert_eq!(frame_at(Duration::from_millis(10)), 480);
    }
}
