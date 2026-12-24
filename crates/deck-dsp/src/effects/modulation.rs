//! Chorus, flanger, phaser, tremolo and vibrato.
//!
//! `spread` settings shift the oscillator between the left and the right channel, which makes a
//! mono voice sound wide.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::delay::DelayLine;
use crate::util::flush;
use crate::util::osc::{LfoShape, Phasor, lfo, sine};
use crate::util::smooth::{SMOOTH_MS, Smoothed};

/// Phase offset of a channel in turns, for a spread of 0 to 100%.
#[inline]
fn channel_phase(ch: usize, spread: f32) -> f32 {
    if ch % 2 == 1 { 0.5 * spread } else { 0.0 }
}

fn percent(v: f32) -> Smoothed {
    Smoothed::new(v / 100.0)
}

params! {
    /// Settings of [`Chorus`].
    ChorusParams {
        /// Speed of the detuning.
        rate_hz: num(0.8, 0.05, 10.0, "Hz", Log) "Rate";
        /// Strength of the detuning.
        depth_ms: num(3.0, 0.0, 10.0, "ms", Linear) "Depth";
        /// Average distance of the copies.
        delay_ms: num(18.0, 5.0, 40.0, "ms", Linear) "Delay";
        /// Number of copies, rounded to a whole number.
        voices: num(3.0, 1.0, 6.0, "", Linear) "Voices";
        /// Difference between left and right.
        spread: num(80.0, 0.0, 100.0, "%", Linear) "Spread";
        /// Share of the copies.
        mix: num(45.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

const MAX_VOICES: usize = 6;

/// Several copies of the signal with slowly moving delays.
#[derive(Debug)]
pub struct Chorus {
    p: ChorusParams,
    sample_rate: f32,
    lines: Vec<DelayLine>,
    phase: Phasor,
    depth: Smoothed,
    delay: Smoothed,
    voice_gains: [Smoothed; MAX_VOICES],
    spread: Smoothed,
    mix: Smoothed,
}

impl Chorus {
    /// Creates the effect.
    pub fn new(p: ChorusParams) -> Self {
        Self {
            sample_rate: 0.0,
            lines: Vec::new(),
            phase: Phasor::default(),
            depth: Smoothed::new(0.0),
            delay: Smoothed::new(0.0),
            voice_gains: [Smoothed::new(0.0); MAX_VOICES],
            spread: percent(p.spread),
            mix: percent(p.mix),
            p,
        }
    }

    fn retune(&mut self) {
        let ms = self.sample_rate * 0.001;
        self.depth.set(self.p.depth_ms * ms);
        self.delay.set(self.p.delay_ms * ms + 2.0);
        let voices = self.p.voices.round() as usize;
        for (i, g) in self.voice_gains.iter_mut().enumerate() {
            g.set(if i < voices {
                (voices as f32).sqrt().recip()
            } else {
                0.0
            });
        }
        self.spread.set(self.p.spread / 100.0);
        self.mix.set(self.p.mix / 100.0);
    }

    fn smoothers(&mut self) -> impl Iterator<Item = &mut Smoothed> {
        self.voice_gains.iter_mut().chain([
            &mut self.depth,
            &mut self.delay,
            &mut self.spread,
            &mut self.mix,
        ])
    }
}

impl Effect for Chorus {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        let max = (0.055 * self.sample_rate) as usize + 8;
        self.lines = vec![DelayLine::new(max); channels];
        let sr = self.sample_rate;
        self.smoothers()
            .for_each(|s| s.prepare(sr, 2.0 * SMOOTH_MS));
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.lines.is_empty() {
            return;
        }
        let increment = self.p.rate_hz / self.sample_rate;
        for frame in interleaved.chunks_exact_mut(self.lines.len()) {
            let phase = self.phase.next(increment);
            let depth = self.depth.next();
            let delay = self.delay.next();
            let spread = self.spread.next();
            let mix = self.mix.next();
            let gains = self.voice_gains.each_mut().map(Smoothed::next);
            for (ch, (x, line)) in frame.iter_mut().zip(&mut self.lines).enumerate() {
                line.push(*x);
                let mut wet = 0.0;
                for (i, g) in gains.iter().enumerate() {
                    if *g > 0.0 {
                        let offset = i as f32 * 0.381_966 + channel_phase(ch, spread);
                        // The delay grows from its base, so it never gets shorter than asked.
                        let d = delay + depth * (0.5 + 0.5 * sine(phase + offset));
                        wet += g * line.read_cubic(d + i as f32 * 0.0021 * self.sample_rate / 6.0);
                    }
                }
                *x += (wet - *x) * mix;
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.phase.reset();
        self.smoothers().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Chorus).clone();
        self.retune();
    }
}

params! {
    /// Settings of [`Flanger`].
    FlangerParams {
        /// Speed of the sweep.
        rate_hz: num(0.25, 0.02, 10.0, "Hz", Log) "Rate";
        /// Width of the sweep.
        depth_ms: num(2.5, 0.0, 10.0, "ms", Linear) "Depth";
        /// Shortest delay.
        delay_ms: num(0.6, 0.1, 10.0, "ms", Log) "Delay";
        /// Resonance; negative values sound hollow.
        feedback: num(55.0, -95.0, 95.0, "%", Linear) "Feedback";
        /// Difference between left and right.
        spread: num(50.0, 0.0, 100.0, "%", Linear) "Spread";
        /// Share of the delayed signal. 50 gives the deepest notches.
        mix: num(50.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// A comb filter that sweeps.
#[derive(Debug)]
pub struct Flanger {
    p: FlangerParams,
    sample_rate: f32,
    lines: Vec<DelayLine>,
    phase: Phasor,
    depth: Smoothed,
    delay: Smoothed,
    feedback: Smoothed,
    spread: Smoothed,
    mix: Smoothed,
}

impl Flanger {
    /// Creates the effect.
    pub fn new(p: FlangerParams) -> Self {
        Self {
            sample_rate: 0.0,
            lines: Vec::new(),
            phase: Phasor::default(),
            depth: Smoothed::new(0.0),
            delay: Smoothed::new(0.0),
            feedback: percent(p.feedback),
            spread: percent(p.spread),
            mix: percent(p.mix),
            p,
        }
    }

    fn retune(&mut self) {
        let ms = self.sample_rate * 0.001;
        self.depth.set(self.p.depth_ms * ms);
        // One sample is already spent by the feedback loop.
        self.delay.set((self.p.delay_ms * ms - 1.0).max(1.0));
        self.feedback.set(self.p.feedback / 100.0);
        self.spread.set(self.p.spread / 100.0);
        self.mix.set(self.p.mix / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 5] {
        [
            &mut self.depth,
            &mut self.delay,
            &mut self.feedback,
            &mut self.spread,
            &mut self.mix,
        ]
    }
}

impl Effect for Flanger {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.lines = vec![DelayLine::new((0.020 * self.sample_rate) as usize + 8); channels];
        let sr = self.sample_rate;
        self.smoothers()
            .into_iter()
            .for_each(|s| s.prepare(sr, 2.0 * SMOOTH_MS));
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.lines.is_empty() {
            return;
        }
        let increment = self.p.rate_hz / self.sample_rate;
        for frame in interleaved.chunks_exact_mut(self.lines.len()) {
            let phase = self.phase.next(increment);
            let depth = self.depth.next();
            let delay = self.delay.next();
            let feedback = self.feedback.next();
            let spread = self.spread.next();
            let mix = self.mix.next();
            for (ch, (x, line)) in frame.iter_mut().zip(&mut self.lines).enumerate() {
                let sweep = 0.5 - 0.5 * sine(phase + 0.25 + channel_phase(ch, spread));
                let wet = line.read_cubic(delay + depth * sweep);
                line.push(flush(*x + wet * feedback));
                *x += (wet - *x) * mix;
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.phase.reset();
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Flanger).clone();
        self.retune();
    }
}

params! {
    /// Settings of [`Phaser`].
    PhaserParams {
        /// Speed of the sweep.
        rate_hz: num(0.4, 0.02, 10.0, "Hz", Log) "Rate";
        /// Lowest frequency of the sweep.
        low_hz: num(300.0, 50.0, 2000.0, "Hz", Log) "From";
        /// Highest frequency of the sweep.
        high_hz: num(3000.0, 500.0, 12000.0, "Hz", Log) "To";
        /// All-pass stages, rounded to an even number; two make one notch.
        stages: num(6.0, 2.0, 12.0, "", Linear) "Stages";
        /// Resonance.
        feedback: num(40.0, -95.0, 95.0, "%", Linear) "Feedback";
        /// Difference between left and right.
        spread: num(50.0, 0.0, 100.0, "%", Linear) "Spread";
        /// Share of the phase-shifted signal. 50 gives the deepest notches.
        mix: num(50.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

const MAX_STAGES: usize = 12;

impl PhaserParams {
    /// All-pass stages in use: `stages` rounded to an even number.
    pub fn stage_count(&self) -> usize {
        ((self.stages / 2.0).round() as usize * 2).clamp(2, MAX_STAGES)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PhaserChannel {
    stages: [f32; MAX_STAGES],
    last: f32,
}

/// Notches that sweep through the spectrum.
#[derive(Debug)]
pub struct Phaser {
    p: PhaserParams,
    sample_rate: f32,
    channels: Vec<PhaserChannel>,
    phase: Phasor,
    low: Smoothed,
    high: Smoothed,
    feedback: Smoothed,
    spread: Smoothed,
    mix: Smoothed,
}

impl Phaser {
    /// Creates the effect.
    pub fn new(p: PhaserParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: Vec::new(),
            phase: Phasor::default(),
            low: Smoothed::new(p.low_hz.ln()),
            high: Smoothed::new(p.high_hz.ln()),
            feedback: percent(p.feedback),
            spread: percent(p.spread),
            mix: percent(p.mix),
            p,
        }
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 5] {
        [
            &mut self.low,
            &mut self.high,
            &mut self.feedback,
            &mut self.spread,
            &mut self.mix,
        ]
    }
}

impl Effect for Phaser {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = vec![PhaserChannel::default(); channels];
        let sr = self.sample_rate;
        self.smoothers()
            .into_iter()
            .for_each(|s| s.prepare(sr, SMOOTH_MS));
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels.is_empty() {
            return;
        }
        let increment = self.p.rate_hz / self.sample_rate;
        let stages = self.p.stage_count();
        for frame in interleaved.chunks_exact_mut(self.channels.len()) {
            let phase = self.phase.next(increment);
            let low = self.low.next();
            let high = self.high.next();
            let feedback = self.feedback.next();
            let spread = self.spread.next();
            let mix = self.mix.next();
            for (ch, (x, state)) in frame.iter_mut().zip(&mut self.channels).enumerate() {
                let sweep = 0.5 + 0.5 * sine(phase + channel_phase(ch, spread));
                let freq = (low + (high - low) * sweep)
                    .exp()
                    .min(0.45 * self.sample_rate);
                let k = (std::f32::consts::PI * freq / self.sample_rate).tan();
                let a = (k - 1.0) / (k + 1.0);
                let mut wet = *x + state.last * feedback;
                for z in &mut state.stages[..stages] {
                    let y = a * wet + *z;
                    *z = flush(wet - a * y);
                    wet = y;
                }
                state.last = flush(wet);
                *x += (wet - *x) * mix;
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.channels.fill(PhaserChannel::default());
        self.phase.reset();
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Phaser);
        self.low.set(p.low_hz.ln());
        self.high.set(p.high_hz.ln());
        self.feedback.set(p.feedback / 100.0);
        self.spread.set(p.spread / 100.0);
        self.mix.set(p.mix / 100.0);
        // The number of stages cannot glide; see `EffectConfig::needs_rebuild`.
        self.p = PhaserParams {
            stages: self.p.stages,
            ..p.clone()
        };
    }
}

params! {
    /// Settings of [`Tremolo`].
    TremoloParams {
        /// Speed.
        rate_hz: num(5.0, 0.1, 40.0, "Hz", Log) "Rate";
        /// Strength: 100 reaches silence.
        depth: num(60.0, 0.0, 100.0, "%", Linear) "Depth";
        /// Shape of the volume curve.
        shape: choice(LfoShape, Sine) "Shape";
        /// Difference between left and right; 100 pans the sound.
        spread: num(0.0, 0.0, 100.0, "%", Linear) "Spread";
    }
}

/// Moves the volume up and down.
#[derive(Debug)]
pub struct Tremolo {
    p: TremoloParams,
    sample_rate: f32,
    channels: usize,
    phase: Phasor,
    depth: Smoothed,
    spread: Smoothed,
}

impl Tremolo {
    /// Creates the effect.
    pub fn new(p: TremoloParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: 0,
            phase: Phasor::default(),
            depth: percent(p.depth),
            spread: percent(p.spread),
            p,
        }
    }
}

impl Effect for Tremolo {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.depth.prepare(self.sample_rate, SMOOTH_MS);
        self.spread.prepare(self.sample_rate, SMOOTH_MS);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let increment = self.p.rate_hz / self.sample_rate;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            // A quarter turn ahead, so the effect starts at full volume.
            let phase = self.phase.next(increment) + 0.25;
            let depth = self.depth.next();
            let spread = self.spread.next();
            for (ch, x) in frame.iter_mut().enumerate() {
                let v = lfo(self.p.shape, phase + channel_phase(ch, spread));
                *x *= 1.0 - depth * (0.5 - 0.5 * v);
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.phase.reset();
        self.depth.finish();
        self.spread.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Tremolo);
        self.depth.set(p.depth / 100.0);
        self.spread.set(p.spread / 100.0);
        // The shape cannot glide; see `EffectConfig::needs_rebuild`.
        self.p = TremoloParams {
            shape: self.p.shape,
            ..p.clone()
        };
    }
}

params! {
    /// Settings of [`Vibrato`].
    VibratoParams {
        /// Speed.
        rate_hz: num(5.5, 0.1, 15.0, "Hz", Log) "Rate";
        /// Furthest the pitch moves up and down.
        depth_cents: num(40.0, 0.0, 200.0, "cents", Linear) "Depth";
    }
}

/// Longest swing of the vibrato delay to one side, in milliseconds.
const VIBRATO_MS: f32 = 12.0;

/// Moves the pitch up and down.
///
/// Very slow and deep settings are limited: the delay behind the effect swings at most 12 ms.
#[derive(Debug)]
pub struct Vibrato {
    sample_rate: f32,
    lines: Vec<DelayLine>,
    phase: Phasor,
    rate: f32,
    /// Delay swing in samples.
    swing: Smoothed,
    p: VibratoParams,
}

impl Vibrato {
    /// Creates the effect.
    pub fn new(p: VibratoParams) -> Self {
        Self {
            sample_rate: 0.0,
            lines: Vec::new(),
            phase: Phasor::default(),
            rate: p.rate_hz,
            swing: Smoothed::new(0.0),
            p,
        }
    }

    fn retune(&mut self) {
        // The pitch ratio of a delay `A sin(wt)` peaks at 1 + A w.
        let ratio = (self.p.depth_cents / 1200.0).exp2() - 1.0;
        let w = std::f32::consts::TAU * self.p.rate_hz / self.sample_rate;
        self.swing
            .set((ratio / w).min(VIBRATO_MS * 0.001 * self.sample_rate));
        self.rate = self.p.rate_hz;
    }
}

impl Effect for Vibrato {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        let max = (2.0 * VIBRATO_MS * 0.001 * self.sample_rate) as usize + 8;
        self.lines = vec![DelayLine::new(max); channels];
        self.swing.prepare(self.sample_rate, 100.0);
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.lines.is_empty() {
            return;
        }
        let increment = self.rate / self.sample_rate;
        for frame in interleaved.chunks_exact_mut(self.lines.len()) {
            let swing = self.swing.next();
            // Starts at the longest point of the swing, where the pitch is unchanged.
            let delay = 1.0 + swing * (1.0 + sine(self.phase.next(increment)));
            for (x, line) in frame.iter_mut().zip(&mut self.lines) {
                line.push(*x);
                *x = line.read_cubic(delay);
            }
        }
    }

    fn latency_samples(&self) -> usize {
        1 + self.swing.target() as usize
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.phase.reset();
        self.swing.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Vibrato).clone();
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, dominant, gain_at, peak, rms, run, sine, spread};

    #[test]
    fn chorus_thickens_and_spreads() {
        let mut fx = Chorus::new(ChorusParams::default());
        fx.prepare(48_000, 2, 480);
        let input = spread(&sine(440.0, 48_000, 96_000), 2);
        let mut s = input.clone();
        run(&mut fx, &mut s, 2);
        let (l, r) = (channel(&s, 2, 0), channel(&s, 2, 1));
        let diff: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        assert!(rms(&diff[9600..]) > 0.05);
        assert!(peak(&s) < 2.0);
        let mut off = Chorus::new(ChorusParams {
            mix: 0.0,
            ..Default::default()
        });
        off.prepare(48_000, 2, 480);
        let mut s = input.clone();
        run(&mut off, &mut s, 2);
        assert_eq!(s, input);
    }

    #[test]
    fn flanger_makes_a_comb() {
        let mut fx = Flanger::new(FlangerParams {
            depth_ms: 0.0,
            delay_ms: 1.0,
            feedback: 0.0,
            ..Default::default()
        });
        fx.prepare(48_000, 2, 480);
        // A 1 ms delay cancels 500 Hz and keeps 1000 Hz.
        assert!(gain_at(&mut fx, 500.0) < -40.0);
        assert!(gain_at(&mut fx, 1000.0).abs() < 0.1);
    }

    #[test]
    fn phaser_places_a_notch_and_stays_stable() {
        let mut fx = Phaser::new(PhaserParams {
            low_hz: 1000.0,
            high_hz: 1000.0,
            stages: 2.0,
            feedback: 0.0,
            ..Default::default()
        });
        fx.prepare(48_000, 2, 480);
        assert!(gain_at(&mut fx, 1000.0) < -50.0);
        assert!(gain_at(&mut fx, 50.0).abs() < 0.2);
        let mut wild = Phaser::new(PhaserParams {
            rate_hz: 10.0,
            feedback: 95.0,
            stages: 12.0,
            ..Default::default()
        });
        wild.prepare(48_000, 1, 480);
        let mut s = sine(700.0, 48_000, 96_000);
        run(&mut wild, &mut s, 1);
        assert!(peak(&s) < 25.0);
    }

    #[test]
    fn tremolo_reaches_its_depth() {
        let mut fx = Tremolo::new(TremoloParams {
            depth: 100.0,
            rate_hz: 2.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s = vec![1.0; 48_000];
        run(&mut fx, &mut s, 1);
        assert!((s[0] - 1.0).abs() < 1e-3);
        assert!(s[12_000].abs() < 1e-3);
        assert!((s[24_000] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn vibrato_bends_by_the_requested_cents() {
        let mut fx = Vibrato::new(VibratoParams {
            rate_hz: 1.0,
            depth_cents: 100.0,
        });
        fx.prepare(48_000, 1, 480);
        let mut s = sine(1000.0, 48_000, 96_000);
        run(&mut fx, &mut s, 1);
        // 100 cents at 1 Hz would need a 9.4 ms swing, which fits.
        let highest = (48_000..90_000)
            .step_by(1000)
            .map(|i| dominant(&s[i..i + 4096], 48_000, 800.0, 1200.0))
            .fold(0.0, f32::max);
        assert!((highest - 1059.5).abs() < 4.0, "{highest}");
    }
}
