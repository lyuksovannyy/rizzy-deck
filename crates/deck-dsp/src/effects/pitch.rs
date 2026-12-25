//! Pitch shifting: a low-latency time-domain mode and a phase vocoder that keeps formants.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::delay::{Align, DelayLine};
use crate::util::fft::{Bin, Envelope, Stft, scaled_size};
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use std::f32::consts::TAU;

choice_enum! {
    /// Algorithm of a [`PitchShift`].
    PitchMode {
        /// Time domain, for live talking: about 10 ms of delay, never more than 20 ms. Formants
        /// move with the pitch.
        LowLatency = "Low latency",
        /// Phase vocoder: clean on any sound and can keep formants, with 43 ms of delay.
        HighQuality = "High quality",
    }
}

params! {
    /// Settings of [`PitchShift`].
    PitchShiftParams {
        /// Pitch change. Fractions are allowed.
        semitones: num(0.0, -24.0, 24.0, "st", Linear) "Pitch";
        /// Algorithm.
        mode: choice(PitchMode, LowLatency) "Mode";
        /// Keeps the size of the speaker, so a higher voice does not become a chipmunk. Only in
        /// high-quality mode.
        preserve_formants: flag(true) "Preserve Formants";
        /// Moves the formants on top of that, when they are preserved.
        formant_semitones: num(0.0, -12.0, 12.0, "st", Linear) "Formants";
        /// Share of the shifted signal.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

fn ratio(semitones: f32) -> f32 {
    (semitones / 12.0).exp2()
}

/// Shifts the pitch by up to two octaves.
pub struct PitchShift {
    p: PitchShiftParams,
    channels: usize,
    engine: Option<Engine>,
    align: Align,
    mix: Smoothed,
    dry: Vec<f32>,
}

enum Engine {
    Time(TimeShifter),
    Spectral(Box<SpectralShifter>),
}

impl PitchShift {
    /// Creates the effect.
    pub fn new(p: PitchShiftParams) -> Self {
        Self {
            channels: 0,
            engine: None,
            align: Align::default(),
            mix: Smoothed::new(p.mix / 100.0),
            dry: Vec::new(),
            p,
        }
    }

    fn retune(&mut self) {
        match &mut self.engine {
            Some(Engine::Time(t)) => t.log_ratio.set(self.p.semitones / 12.0),
            Some(Engine::Spectral(s)) => {
                s.ratio = ratio(self.p.semitones);
                s.formant = self
                    .p
                    .preserve_formants
                    .then(|| ratio(self.p.formant_semitones));
            }
            None => {}
        }
    }
}

impl Effect for PitchShift {
    fn prepare(&mut self, sample_rate: u32, channels: usize, max_block: usize) {
        let sr = sample_rate as f32;
        self.channels = channels;
        if channels == 0 {
            self.engine = None;
            return;
        }
        self.engine = Some(match self.p.mode {
            PitchMode::LowLatency => Engine::Time(TimeShifter::new(sr, channels)),
            PitchMode::HighQuality => {
                Engine::Spectral(Box::new(SpectralShifter::new(sr, channels)))
            }
        });
        self.mix.prepare(sr, SMOOTH_MS);
        self.align = Align::new(channels, self.latency_samples());
        self.dry = vec![0.0; channels * max_block.max(1)];
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        let Some(engine) = &mut self.engine else {
            return;
        };
        for block in interleaved.chunks_mut(self.dry.len()) {
            let dry = &mut self.dry[..block.len()];
            for (d, x) in dry.iter_mut().zip(block.iter()) {
                *d = self.align.tick(*x);
            }
            match engine {
                Engine::Time(t) => t.process(block),
                Engine::Spectral(s) => s.process(block),
            }
            if self.mix.is_moving() || self.mix.value() != 1.0 {
                for (frame, dry) in block
                    .chunks_exact_mut(self.channels)
                    .zip(dry.chunks_exact(self.channels))
                {
                    let mix = self.mix.next();
                    for (x, d) in frame.iter_mut().zip(dry) {
                        *x = d + (*x - d) * mix;
                    }
                }
            }
        }
    }

    fn latency_samples(&self) -> usize {
        match &self.engine {
            Some(Engine::Time(t)) => t.latency(),
            Some(Engine::Spectral(s)) => s.stft.latency(),
            None => 0,
        }
    }

    fn reset(&mut self) {
        self.align.clear();
        self.mix.finish();
        match &mut self.engine {
            Some(Engine::Time(t)) => t.reset(),
            Some(Engine::Spectral(s)) => s.reset(),
            None => {}
        }
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, PitchShift);
        self.mix.set(p.mix / 100.0);
        // The running engine keeps its mode; see `EffectConfig::needs_rebuild`.
        self.p = PitchShiftParams {
            mode: self.p.mode,
            ..p.clone()
        };
        self.retune();
    }
}

/// Longest splice: one period of an 80 Hz voice.
const LONGEST_MS: f32 = 12.5;
/// Crossfade of a splice at a ratio of 1 or below; shorter above.
const FADE_MS: f32 = 5.0;
/// Closest the read head may come to the newest sample.
const GUARD: f32 = 3.0;

/// A read head that runs through a delay line at another speed.
///
/// Reading faster than writing raises the pitch, and the head runs into the newest sample; reading
/// slower lowers it, and the head falls behind. Then the head jumps by a distance at which the
/// signal looks the same, which is a multiple of its period, and crossfades over the seam. Finding
/// that distance is what separates this from the warbling of a plain two-tap shifter.
struct TimeShifter {
    lines: Vec<DelayLine>,
    /// Average of the channels, for finding the period.
    mono: DelayLine,
    /// Distance of the read head from the newest sample.
    delay: f32,
    /// Head that fades out after a jump.
    old_delay: f32,
    /// Remaining crossfade samples, its length, and how alike both sides are.
    fade: f32,
    fade_len: f32,
    similarity: f32,
    pub log_ratio: Smoothed,
    /// Longest jump in samples.
    longest: usize,
    /// Step between samples in the coarse search.
    stride: usize,
    window: usize,
    full_fade: f32,
}

impl TimeShifter {
    fn new(sample_rate: f32, channels: usize) -> Self {
        let longest = (LONGEST_MS * 0.001 * sample_rate) as usize;
        let window = (0.010 * sample_rate) as usize;
        let max = 2 * longest + window + (0.02 * sample_rate) as usize;
        let mut log_ratio = Smoothed::new(0.0);
        log_ratio.prepare(sample_rate, 30.0);
        Self {
            lines: vec![DelayLine::new(max); channels],
            mono: DelayLine::new(max),
            delay: 0.0,
            old_delay: 0.0,
            fade: 0.0,
            fade_len: 1.0,
            similarity: 1.0,
            log_ratio,
            longest,
            stride: ((sample_rate / 12_000.0) as usize).max(1),
            window,
            full_fade: FADE_MS * 0.001 * sample_rate,
        }
    }

    /// Crossfade length and closest allowed distance at a pitch ratio.
    fn limits(&self, ratio: f32) -> (f32, f32) {
        let fade = self.full_fade / ratio.max(1.0);
        // While the old head fades out it still runs towards the newest sample.
        (fade, GUARD + (ratio - 1.0).max(0.0) * fade)
    }

    /// Average delay. The real one moves by up to half a jump around it.
    fn latency(&self) -> usize {
        let (_, closest) = self.limits(self.log_ratio.target().exp2());
        (closest + 0.5 * self.longest as f32) as usize
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.mono.clear();
        self.log_ratio.finish();
        self.delay = self.latency() as f32;
        self.fade = 0.0;
    }

    /// How alike the signal is behind two read positions, -1 to 1.
    fn likeness(&self, a: usize, b: usize, stride: usize) -> f32 {
        let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
        for i in (0..self.window).step_by(stride) {
            let (x, y) = (self.mono.read(a + i), self.mono.read(b + i));
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        let energy = (aa * bb).sqrt();
        if energy < 1e-9 { 0.0 } else { ab / energy }
    }

    /// Best jump distance between `shortest` and the longest, backwards or forwards in time.
    fn find_jump(&self, shortest: usize, back: bool) -> (f32, f32) {
        let from = self.delay as usize;
        let to = |jump: usize| if back { from + jump } else { from - jump };
        let score = |jump: usize, stride: usize| {
            // Between equally good distances, a longer one means fewer seams.
            self.likeness(from, to(jump), stride) + 0.02 * jump as f32 / self.longest as f32
        };
        let shortest = shortest.min(self.longest - 1);
        let coarse = self.stride.div_ceil(2);
        let mut best = (f32::MIN, self.longest);
        for jump in (shortest..=self.longest).step_by(coarse) {
            let s = score(jump, self.stride);
            if s > best.0 {
                best = (s, jump);
            }
        }
        let center = best.1;
        best.0 = f32::MIN;
        for jump in
            center.saturating_sub(coarse).max(shortest)..=(center + coarse).min(self.longest)
        {
            let s = score(jump, 1);
            if s > best.0 {
                best = (s, jump);
            }
        }
        // A parabola through the neighbors finds the fraction of a sample.
        let (s, jump) = best;
        let mut exact = jump as f32;
        if jump > shortest && jump < self.longest {
            let (l, r) = (score(jump - 1, 1), score(jump + 1, 1));
            let curve = l - 2.0 * s + r;
            if curve < -1e-9 {
                exact += (0.5 * (l - r) / curve).clamp(-0.5, 0.5);
            }
        }
        (exact, s.clamp(-0.5, 1.0))
    }

    fn jump(&mut self, distance: f32, similarity: f32, fade: f32) {
        self.old_delay = self.delay;
        self.delay += distance;
        self.fade = fade;
        self.fade_len = fade;
        self.similarity = similarity;
    }

    fn process(&mut self, block: &mut [f32]) {
        let channels = self.lines.len();
        for frame in block.chunks_exact_mut(channels) {
            let mut sum = 0.0;
            for (x, line) in frame.iter().zip(&mut self.lines) {
                line.push(*x);
                sum += x;
            }
            self.mono.push(sum / channels as f32);

            let ratio = self.log_ratio.next().exp2();
            let (fade, closest) = self.limits(ratio);
            if self.fade <= 0.0 {
                // The far limit leaves room for the longest jump in either direction.
                let farthest = closest + self.longest as f32 + 4.0;
                if self.delay < closest {
                    // The jump must outlast its own crossfade.
                    let shortest = (closest - GUARD).max(self.longest as f32 * 0.16) as usize + 2;
                    let (distance, similarity) = self.find_jump(shortest, true);
                    self.jump(distance, similarity, fade);
                } else if self.delay > farthest {
                    let shortest = (self.longest as f32 * 0.16) as usize;
                    let (distance, similarity) = self.find_jump(shortest, false);
                    self.jump(-distance, similarity, fade);
                }
            }

            if self.fade > 0.0 {
                let t = 1.0 - self.fade / self.fade_len;
                let smooth = t * t * (3.0 - 2.0 * t);
                let (a, b) = (1.0 - smooth, smooth);
                // Keeps the level constant whether the two sides are alike or not.
                let norm = (a * a + b * b + 2.0 * a * b * self.similarity)
                    .max(0.25)
                    .sqrt()
                    .recip();
                for (x, line) in frame.iter_mut().zip(&self.lines) {
                    let old = line.read_cubic(self.old_delay.max(1.0));
                    let new = line.read_cubic(self.delay.max(1.0));
                    *x = (old * a + new * b) * norm;
                }
                self.fade -= 1.0;
                self.old_delay += 1.0 - ratio;
            } else {
                for (x, line) in frame.iter_mut().zip(&self.lines) {
                    *x = line.read_cubic(self.delay.max(1.0));
                }
            }
            self.delay += 1.0 - ratio;
        }
    }
}

/// Phase memory of one channel.
struct SpectralState {
    /// Input phases of the previous frame.
    analysis: Vec<f32>,
    /// Output phases of the previous frame.
    synthesis: Vec<f32>,
}

/// Peak-based phase vocoder after Laroche and Dolson.
///
/// Every spectral peak moves to its new frequency as one piece, with the bins around it locked to
/// its phase. That avoids the hollow sound of shifting each bin alone.
struct SpectralShifter {
    stft: Stft,
    envelope: Envelope,
    states: Vec<SpectralState>,
    pub ratio: f32,
    /// Formant ratio when formants are preserved.
    pub formant: Option<f32>,
    size: usize,
    hop: usize,
    magnitudes: Vec<f32>,
    phases: Vec<f32>,
    peaks: Vec<usize>,
    shifted: Vec<Bin>,
    next_phase: Vec<f32>,
    /// Magnitude of the strongest input that landed in each output bin.
    strongest: Vec<f32>,
}

#[inline]
fn wrap(phase: f32) -> f32 {
    phase - TAU * (phase / TAU).round()
}

/// Reads an envelope between bins.
#[inline]
pub(super) fn sample(values: &[f32], at: f32) -> f32 {
    let last = values.len() - 1;
    if at >= last as f32 {
        return values[last];
    }
    let i = at as usize;
    values[i] + (values[i + 1] - values[i]) * (at - i as f32)
}

/// Removes peaks that are only ripples of the window around a much louder peak. Their phase
/// belongs to that peak, so on their own they would be moved to a wrong place.
fn drop_side_lobes(peaks: &mut Vec<usize>, magnitudes: &[f32]) {
    /// Bins around a peak in which its side lobes matter.
    const REACH: usize = 40;
    let mut kept = 0;
    for i in 0..peaks.len() {
        let peak = peaks[i];
        // The side lobes of a Hann window start 31 dB down, 2.5 bins away, and fall by 18 dB per
        // octave. Kept peaks have moved to the front of the list; the rest is still in place.
        let hides = |other: usize| {
            let distance = other.abs_diff(peak) as f32;
            magnitudes[peak] < magnitudes[other] * 0.06 * (2.5 / distance).powi(3).min(1.0)
        };
        let before = peaks[..kept]
            .iter()
            .rev()
            .take_while(|p| peak - **p <= REACH);
        let after = peaks[i + 1..].iter().take_while(|p| **p - peak <= REACH);
        if !before.chain(after).any(|p| hides(*p)) {
            peaks[kept] = peak;
            kept += 1;
        }
    }
    peaks.truncate(kept);
}

impl SpectralShifter {
    fn new(sample_rate: f32, channels: usize) -> Self {
        let size = scaled_size(2048, sample_rate);
        let bins = size / 2 + 1;
        Self {
            stft: Stft::new(channels, size, size / 4),
            envelope: Envelope::new(size, sample_rate),
            states: (0..channels)
                .map(|_| SpectralState {
                    analysis: vec![0.0; bins],
                    synthesis: vec![0.0; bins],
                })
                .collect(),
            ratio: 1.0,
            formant: None,
            size,
            hop: size / 4,
            magnitudes: vec![0.0; bins],
            phases: vec![0.0; bins],
            peaks: Vec::with_capacity(bins),
            shifted: vec![Bin::default(); bins],
            next_phase: vec![0.0; bins],
            strongest: vec![0.0; bins],
        }
    }

    fn reset(&mut self) {
        self.stft.reset();
        for s in &mut self.states {
            s.analysis.fill(0.0);
            s.synthesis.fill(0.0);
        }
    }

    fn process(&mut self, block: &mut [f32]) {
        let Self {
            stft,
            envelope,
            states,
            magnitudes,
            phases,
            peaks,
            shifted,
            next_phase,
            strongest,
            ..
        } = self;
        let (ratio, formant, size, hop) = (self.ratio, self.formant, self.size, self.hop);
        let hz = TAU / size as f32;
        stft.process(block, |ch, spectrum| {
            let state = &mut states[ch];
            let bins = spectrum.len();
            for ((m, p), s) in magnitudes.iter_mut().zip(&mut *phases).zip(&*spectrum) {
                *m = s.norm();
                *p = s.im.atan2(s.re);
            }
            let outline = formant.map(|f| (envelope.estimate(magnitudes), f));

            peaks.clear();
            for k in 2..bins - 2 {
                let m = magnitudes[k];
                if m > 1e-6
                    && m >= magnitudes[k - 1]
                    && m > magnitudes[k + 1]
                    && m > magnitudes[k - 2]
                    && m > magnitudes[k + 2]
                {
                    peaks.push(k);
                }
            }
            drop_side_lobes(peaks, magnitudes);

            shifted.fill(Bin::default());
            next_phase.copy_from_slice(phases);
            strongest.fill(0.0);
            for (i, &peak) in peaks.iter().enumerate() {
                // The exact frequency follows from how far the phase moved since the last frame.
                let expected = peak as f32 * hz;
                let moved = wrap(phases[peak] - state.analysis[peak] - expected * hop as f32);
                let frequency = expected + moved / hop as f32;
                let offset = (frequency * (ratio - 1.0) / hz).round() as isize;
                let target = peak as isize + offset;
                if target < 1 || target >= bins as isize - 1 {
                    continue;
                }
                let phase = state.synthesis[target as usize] + frequency * ratio * hop as f32;
                let turn = wrap(phase - phases[peak]);
                let rotation = Bin::new(turn.cos(), turn.sin());
                // Each bin belongs to the nearest peak.
                let first = if i == 0 {
                    0
                } else {
                    (peaks[i - 1] + peak) / 2 + 1
                };
                let last = peaks.get(i + 1).map_or(bins - 1, |next| (peak + next) / 2);
                for k in first..=last {
                    let to = k as isize + offset;
                    if to < 0 || to >= bins as isize {
                        continue;
                    }
                    let to = to as usize;
                    let gain = outline.map_or(1.0, |(env, f)| {
                        (sample(env, to as f32 / f) - env[k]).clamp(-5.0, 5.0).exp()
                    });
                    shifted[to] += spectrum[k] * rotation * gain;
                    // Where peaks overlap, the louder one owns the phase.
                    if magnitudes[k] > strongest[to] {
                        strongest[to] = magnitudes[k];
                        next_phase[to] = wrap(phases[k] + turn);
                    }
                }
            }
            state.analysis.copy_from_slice(phases);
            state.synthesis.copy_from_slice(next_phase);
            spectrum.copy_from_slice(shifted);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{band_energy, dominant, peak, rms, run, sine, voice};

    fn shift(p: PitchShiftParams, input: &[f32], sample_rate: u32) -> Vec<f32> {
        let mut fx = PitchShift::new(p);
        fx.prepare(sample_rate, 1, 480);
        let mut s = input.to_vec();
        run(&mut fx, &mut s, 1);
        s
    }

    #[test]
    fn sine_moves_by_the_requested_ratio() {
        for mode in PitchMode::ALL {
            for sample_rate in [44_100, 48_000] {
                for semitones in [-24.0, -12.0, -5.0, -0.5, 0.0, 3.0, 7.0, 12.0, 24.0] {
                    for freq in [220.0, 1000.0] {
                        let input = sine(freq, sample_rate, 3 * sample_rate as usize);
                        let p = PitchShiftParams {
                            semitones,
                            mode: *mode,
                            preserve_formants: false,
                            ..Default::default()
                        };
                        let s = shift(p, &input, sample_rate);
                        let s = &s[sample_rate as usize..];
                        let expected = freq * ratio(semitones);
                        let got = dominant(s, sample_rate, 30.0, 8000.0);
                        let cents = 1200.0 * (got / expected).log2();
                        assert!(
                            cents.abs() < 5.0,
                            "{mode:?} {semitones} {freq}: {got} vs {expected}"
                        );
                        let level = rms(s) / rms(&input);
                        assert!(
                            (0.8..1.2).contains(&level),
                            "{mode:?} {semitones} {freq}: {level}"
                        );
                        // Nearly all of the energy is at the new pitch.
                        let near = band_energy(s, sample_rate, expected * 0.94, expected * 1.06);
                        let all = band_energy(s, sample_rate, 20.0, 20_000.0);
                        assert!(
                            near / all > 0.98,
                            "{mode:?} {semitones} {freq}: {}",
                            near / all
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn low_latency_mode_stays_under_20_ms() {
        for semitones in [-24.0, -12.0, 0.0, 12.0, 24.0] {
            let mut fx = PitchShift::new(PitchShiftParams {
                semitones,
                ..Default::default()
            });
            fx.prepare(48_000, 1, 480);
            assert!(fx.latency_samples() < 960);
            // A burst after silence must be audible within 20 ms.
            let mut s = vec![0.0; 24_000];
            s.extend(sine(300.0, 48_000, 24_000));
            run(&mut fx, &mut s, 1);
            let start = s.iter().position(|x| x.abs() > 0.05).unwrap();
            assert!((24_000..24_960).contains(&start), "{semitones}: {start}");
        }
    }

    #[test]
    fn high_quality_mode_keeps_formants() {
        let input = voice(48_000, 144_000);
        // Center of energy around the first two formants.
        let brightness = |s: &[f32]| {
            band_energy(&s[24_000..], 48_000, 1700.0, 6000.0)
                / band_energy(&s[24_000..], 48_000, 300.0, 1700.0)
        };
        let run = |preserve_formants| {
            brightness(&shift(
                PitchShiftParams {
                    semitones: 10.0,
                    mode: PitchMode::HighQuality,
                    preserve_formants,
                    ..Default::default()
                },
                &input,
                48_000,
            ))
        };
        let original = brightness(&input);
        let (kept, moved) = (run(true), run(false));
        assert!((kept / original).ln().abs() < 0.7, "{original} kept {kept}");
        assert!(moved / original > 2.5, "{original} moved {moved}");
    }

    #[test]
    fn voice_stays_at_a_sane_level() {
        let input = voice(48_000, 96_000);
        for mode in PitchMode::ALL {
            for semitones in [-9.0, 6.0] {
                let s = shift(
                    PitchShiftParams {
                        semitones,
                        mode: *mode,
                        ..Default::default()
                    },
                    &input,
                    48_000,
                );
                let level = rms(&s[9600..]) / rms(&input[9600..]);
                assert!((0.6..1.5).contains(&level), "{mode:?} {semitones}: {level}");
                assert!(peak(&s) < 2.5 * peak(&input));
            }
        }
    }

    #[test]
    fn gliding_the_pitch_does_not_click() {
        let mut fx = PitchShift::new(PitchShiftParams::default());
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(200.0, 48_000, 96_000);
        for (i, block) in s.chunks_mut(480).enumerate() {
            let semitones = if (i / 20) % 2 == 0 { 4.0 } else { -4.0 };
            fx.update(
                &PitchShiftParams {
                    semitones,
                    ..Default::default()
                }
                .into(),
            );
            fx.process(block);
        }
        let step = s
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        // A 252 Hz sine moves at most 0.033 per sample.
        assert!(step < 0.08, "{step}");
    }
}
