//! Robot, vocoder and whisper.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::biquad::{Coeffs, Shape, State};
use crate::util::delay::Align;
use crate::util::fft::{Envelope, Stft, scaled_size};
use crate::util::osc::{Noise, Phasor, poly_blep, sine};
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use crate::util::{db_to_gain, flush, time_coeff};
use std::f32::consts::TAU;

choice_enum! {
    /// Algorithm of a [`Robot`].
    RobotMode {
        /// Every syllable gets the same pitch.
        FixedPitch = "Fixed pitch",
        /// Multiplies the voice with a tone: metallic, without latency.
        RingModulation = "Ring modulation",
    }
}

params! {
    /// Settings of [`Robot`].
    RobotParams {
        /// Algorithm.
        mode: choice(RobotMode, FixedPitch) "Mode";
        /// Pitch of the robot, or frequency of the ring modulator. Fixed pitch starts at 50 Hz;
        /// lower values count as 50.
        freq_hz: num(110.0, 20.0, 1000.0, "Hz", Log) "Pitch";
        /// Share of the robot voice.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Lowest pitch of the fixed pitch mode in Hz.
const LOWEST_PITCH: f32 = 50.0;

/// Robot voice.
///
/// Fixed pitch mode takes one short spectrum per period of the wanted pitch and sets all phases to
/// zero, so every frame becomes one pulse with the sound of the voice at that moment.
pub struct Robot {
    p: RobotParams,
    sample_rate: f32,
    channels: usize,
    stft: Option<Stft>,
    phase: Phasor,
    freq: Smoothed,
    align: Align,
    dry: Vec<f32>,
    mix: Smoothed,
}

impl Robot {
    /// Creates the effect.
    pub fn new(p: RobotParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: 0,
            stft: None,
            phase: Phasor::default(),
            freq: Smoothed::new(p.freq_hz),
            align: Align::default(),
            dry: Vec::new(),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }

    fn hop(&self) -> usize {
        (self.sample_rate / self.p.freq_hz.max(LOWEST_PITCH)).round() as usize
    }
}

impl Effect for Robot {
    fn prepare(&mut self, sample_rate: u32, channels: usize, max_block: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        // The window must hold one period of the lowest pitch.
        let size = ((sample_rate as f32 / LOWEST_PITCH) as usize + 1).next_power_of_two();
        self.stft = (self.p.mode == RobotMode::FixedPitch && channels > 0)
            .then(|| Stft::new(channels, size, self.hop()));
        self.align = Align::new(channels, self.latency_samples());
        self.dry = vec![0.0; channels * max_block.max(1)];
        self.freq.prepare(self.sample_rate, SMOOTH_MS);
        self.mix.prepare(self.sample_rate, SMOOTH_MS);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        for block in interleaved.chunks_mut(self.dry.len()) {
            let dry = &mut self.dry[..block.len()];
            for (d, x) in dry.iter_mut().zip(block.iter()) {
                *d = self.align.tick(*x);
            }
            if let Some(stft) = &mut self.stft {
                stft.process(block, |_, spectrum| {
                    for (k, s) in spectrum.iter_mut().enumerate() {
                        // Alternating signs put the pulse in the middle of the window.
                        let m = s.norm();
                        s.re = if k % 2 == 0 { m } else { -m };
                        s.im = 0.0;
                    }
                });
            } else {
                for frame in block.chunks_exact_mut(self.channels) {
                    let m = sine(self.phase.next(self.freq.next() / self.sample_rate));
                    // sqrt(2) makes up for the average level of a sine.
                    frame
                        .iter_mut()
                        .for_each(|x| *x *= m * std::f32::consts::SQRT_2);
                }
            }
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

    fn latency_samples(&self) -> usize {
        // The pulse in the middle of the window stands for the whole window.
        self.stft.as_ref().map_or(0, Stft::latency)
    }

    fn reset(&mut self) {
        if let Some(stft) = &mut self.stft {
            stft.reset();
        }
        self.phase.reset();
        self.align.clear();
        self.freq.finish();
        self.mix.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Robot);
        self.p = RobotParams {
            mode: self.p.mode,
            ..p.clone()
        };
        self.freq.set(self.p.freq_hz);
        self.mix.set(self.p.mix / 100.0);
        let hop = self.hop();
        if let Some(stft) = &mut self.stft {
            stft.set_hop(hop);
        }
    }
}

choice_enum! {
    /// Sound source of a [`Vocoder`].
    Carrier {
        /// Bright and buzzy.
        Saw = "Saw",
        /// Hollow.
        Square = "Square",
        /// A minor chord of saws.
        Chord = "Minor chord",
        /// Two slightly detuned saws an octave apart.
        Wide = "Detuned octaves",
        /// Noise, like a loud whisper.
        Noise = "Noise",
    }
}

params! {
    /// Settings of [`Vocoder`].
    VocoderParams {
        /// Sound source.
        carrier: choice(Carrier, Saw) "Carrier";
        /// Pitch of the sound source.
        freq_hz: num(110.0, 30.0, 1000.0, "Hz", Log) "Pitch";
        /// Number of frequency bands, rounded: more are easier to understand.
        bands: num(20.0, 8.0, 32.0, "", Linear) "Bands";
        /// Time the bands take to follow the voice down.
        release_ms: num(25.0, 2.0, 500.0, "ms", Log) "Release";
        /// Noise for S and T sounds, which a tone cannot make.
        sibilance: num(35.0, 0.0, 100.0, "%", Linear) "Sibilance";
        /// Volume of the vocoder.
        output_db: num(0.0, -24.0, 24.0, "dB", Linear) "Output";
        /// Share of the vocoder.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

const MAX_VOCODER_BANDS: usize = 32;

impl VocoderParams {
    /// Frequency bands in use: `bands` as a whole number.
    pub fn band_count(&self) -> usize {
        (self.bands.round() as usize).clamp(8, MAX_VOCODER_BANDS)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct VocoderBand {
    filter: Option<Coeffs>,
    voice: [State; 2],
    carrier: [State; 2],
    envelope: f32,
}

/// A channel vocoder with its own sound source.
///
/// The voice is analyzed as mono and the result goes to every channel.
pub struct Vocoder {
    p: VocoderParams,
    sample_rate: f32,
    channels: usize,
    bands: Box<[VocoderBand; MAX_VOCODER_BANDS]>,
    count: usize,
    oscillators: [Phasor; 4],
    noise: Noise,
    /// Envelope and filter of the sibilant range.
    hiss_voice: State,
    hiss_noise: State,
    hiss_filter: Coeffs,
    hiss_envelope: f32,
    release: f32,
    attack: f32,
    freq: Smoothed,
    sibilance: Smoothed,
    output: Smoothed,
    mix: Smoothed,
}

/// A saw wave without most of its aliasing.
#[inline]
fn saw(phasor: &mut Phasor, increment: f32) -> f32 {
    let p = phasor.next(increment);
    2.0 * p - 1.0 - poly_blep(p, increment)
}

impl Vocoder {
    /// Creates the effect.
    pub fn new(p: VocoderParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: 0,
            bands: Box::new([VocoderBand::default(); MAX_VOCODER_BANDS]),
            count: 0,
            oscillators: [Phasor::default(); 4],
            noise: Noise::new(0x7a11),
            hiss_voice: State::default(),
            hiss_noise: State::default(),
            hiss_filter: Coeffs::IDENTITY,
            hiss_envelope: 0.0,
            release: 0.0,
            attack: 0.0,
            freq: Smoothed::new(p.freq_hz.log2()),
            sibilance: Smoothed::new(p.sibilance / 100.0),
            output: Smoothed::new(db_to_gain(p.output_db)),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }

    fn design_bands(&mut self) {
        let count = self.p.band_count();
        self.count = count;
        let (low, high) = (90.0f64, 8500.0f64.min(0.42 * f64::from(self.sample_rate)));
        let step = (high / low).powf(1.0 / (count - 1) as f64);
        // Neighboring bands meet about 3 dB below their centers.
        let q = 1.2 * step.sqrt() / (step - 1.0);
        for (i, band) in self.bands.iter_mut().enumerate() {
            let freq = low * step.powi(i as i32);
            band.filter = (i < count).then(|| {
                Coeffs::design(Shape::BandPass, f64::from(self.sample_rate), freq, q, 0.0)
            });
        }
    }

    fn retune(&mut self) {
        self.release = time_coeff(self.p.release_ms * 0.001, self.sample_rate);
        self.freq.set(self.p.freq_hz.log2());
        self.sibilance.set(self.p.sibilance / 100.0);
        self.output.set(db_to_gain(self.p.output_db));
        self.mix.set(self.p.mix / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 4] {
        [
            &mut self.freq,
            &mut self.sibilance,
            &mut self.output,
            &mut self.mix,
        ]
    }

    #[inline]
    fn carrier(&mut self, increment: f32) -> f32 {
        let [a, b, c, d] = &mut self.oscillators;
        match self.p.carrier {
            Carrier::Saw => saw(a, increment),
            Carrier::Square => {
                // Two saws half a turn apart make a square.
                let p = a.next(increment);
                let half = (p + 0.5).fract();
                let wave = if p < 0.5 { 1.0 } else { -1.0 };
                0.7 * (wave + poly_blep(p, increment) - poly_blep(half, increment))
            }
            Carrier::Chord => {
                0.5 * (saw(a, increment)
                    + saw(b, increment * 1.189_207)
                    + saw(c, increment * 1.498_307)
                    + saw(d, increment * 2.0))
            }
            Carrier::Wide => {
                0.6 * (saw(a, increment * 0.997)
                    + saw(b, increment * 1.003)
                    + saw(c, increment * 0.5))
            }
            Carrier::Noise => self.noise.next(),
        }
    }
}

impl Effect for Vocoder {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        let sr = self.sample_rate;
        self.attack = time_coeff(0.002, sr);
        self.hiss_filter = Coeffs::design(Shape::HighPass, f64::from(sr), 5000.0, 0.707, 0.0);
        self.design_bands();
        self.smoothers()
            .into_iter()
            .for_each(|s| s.prepare(sr, SMOOTH_MS));
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let scale = 1.0 / self.channels as f32;
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let voice = f64::from(frame.iter().sum::<f32>() * scale);
            let increment = self.freq.next().exp2() / self.sample_rate;
            let carrier = f64::from(self.carrier(increment));
            let (attack, release) = (self.attack, self.release);
            let mut wet = 0.0f32;
            for band in &mut self.bands[..self.count] {
                let Some(c) = &band.filter else { continue };
                let v = band.voice[0].tick(c, voice);
                let v = band.voice[1].tick(c, v).abs() as f32;
                let coeff = if v > band.envelope { attack } else { release };
                band.envelope = flush(v + (band.envelope - v) * coeff);
                let y = band.carrier[0].tick(c, carrier);
                wet += band.carrier[1].tick(c, y) as f32 * band.envelope;
            }
            let h = self.hiss_voice.tick(&self.hiss_filter, voice).abs() as f32;
            let coeff = if h > self.hiss_envelope {
                attack
            } else {
                release
            };
            self.hiss_envelope = flush(h + (self.hiss_envelope - h) * coeff);
            let hiss = f64::from(self.noise.next());
            let hiss = self.hiss_noise.tick(&self.hiss_filter, hiss) as f32
                * self.hiss_envelope
                * self.sibilance.next()
                * 3.0;
            // A saw spreads its energy over many bands, so each one is quiet.
            let wet = (wet * 9.0 + hiss) * self.output.next();
            let mix = self.mix.next();
            frame.iter_mut().for_each(|x| *x += (wet - *x) * mix);
        }
        for band in self.bands.iter_mut() {
            band.voice.iter_mut().for_each(State::flush);
            band.carrier.iter_mut().for_each(State::flush);
        }
        self.hiss_voice.flush();
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        for band in self.bands.iter_mut() {
            *band = VocoderBand {
                filter: band.filter,
                ..VocoderBand::default()
            };
        }
        self.oscillators = [Phasor::default(); 4];
        self.hiss_voice = State::default();
        self.hiss_noise = State::default();
        self.hiss_envelope = 0.0;
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        // Carrier and bands cannot glide; see `EffectConfig::needs_rebuild`.
        self.p = VocoderParams {
            carrier: self.p.carrier,
            bands: self.p.bands,
            ..params_or_return!(config, Vocoder).clone()
        };
        self.retune();
    }
}

params! {
    /// Settings of [`Whisper`].
    WhisperParams {
        /// How much of the pitch is removed: 0 keeps the tone of the voice under the noise, 100
        /// leaves breath only.
        breath: num(100.0, 0.0, 100.0, "%", Linear) "Breath";
        /// Volume of the whisper.
        output_db: num(3.0, -24.0, 24.0, "dB", Linear) "Output";
        /// Share of the whisper.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Replaces the tone of the vocal cords by noise with the same formants. Latency: 21 ms.
pub struct Whisper {
    p: WhisperParams,
    channels: usize,
    sample_rate: f32,
    engine: Option<(Stft, Envelope)>,
    magnitudes: Vec<f32>,
    noise: Noise,
    align: Align,
    dry: Vec<f32>,
    output: Smoothed,
    mix: Smoothed,
}

impl Whisper {
    /// Creates the effect.
    pub fn new(p: WhisperParams) -> Self {
        Self {
            channels: 0,
            sample_rate: 0.0,
            engine: None,
            magnitudes: Vec::new(),
            noise: Noise::new(0x3e3e),
            align: Align::default(),
            dry: Vec::new(),
            output: Smoothed::new(db_to_gain(p.output_db)),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }
}

impl Effect for Whisper {
    fn prepare(&mut self, sample_rate: u32, channels: usize, max_block: usize) {
        self.channels = channels;
        if channels == 0 {
            self.engine = None;
            return;
        }
        let sr = sample_rate as f32;
        self.sample_rate = sr;
        let size = scaled_size(1024, sr);
        self.engine = Some((Stft::new(channels, size, size / 4), Envelope::new(size, sr)));
        self.magnitudes = vec![0.0; size / 2 + 1];
        self.align = Align::new(channels, size);
        self.dry = vec![0.0; channels * max_block.max(1)];
        self.output.prepare(sr, SMOOTH_MS);
        self.mix.prepare(sr, SMOOTH_MS);
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        let Some((stft, envelope)) = &mut self.engine else {
            return;
        };
        let magnitudes = &mut self.magnitudes;
        let noise = &mut self.noise;
        let breath = self.p.breath / 100.0;
        // Whispering has almost nothing below 300 Hz.
        let low_bin = 300.0 * 2.0 * magnitudes.len() as f32 / self.sample_rate;
        for block in interleaved.chunks_mut(self.dry.len()) {
            let dry = &mut self.dry[..block.len()];
            for (d, x) in dry.iter_mut().zip(block.iter()) {
                *d = self.align.tick(*x);
            }
            stft.process(block, |_, spectrum| {
                for (m, s) in magnitudes.iter_mut().zip(&*spectrum) {
                    *m = s.norm();
                }
                let env = envelope.estimate(magnitudes);
                for (k, (s, e)) in spectrum.iter_mut().zip(env).enumerate() {
                    let tilt = (k as f32 / low_bin).min(1.0);
                    let m = e.exp() * 0.5 * tilt * tilt * breath;
                    let (sin, cos) = (noise.next() * 0.5 * TAU).sin_cos();
                    s.re = s.re * (1.0 - breath) + m * cos;
                    s.im = s.im * (1.0 - breath) + m * sin;
                }
            });
            for (frame, dry) in block
                .chunks_exact_mut(self.channels)
                .zip(dry.chunks_exact(self.channels))
            {
                let output = self.output.next();
                let mix = self.mix.next();
                for (x, d) in frame.iter_mut().zip(dry) {
                    *x = d + (*x * output - d) * mix;
                }
            }
        }
    }

    fn latency_samples(&self) -> usize {
        self.engine.as_ref().map_or(0, |(stft, _)| stft.latency())
    }

    fn reset(&mut self) {
        if let Some((stft, _)) = &mut self.engine {
            stft.reset();
        }
        self.align.clear();
        self.output.finish();
        self.mix.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Whisper).clone();
        self.output.set(db_to_gain(self.p.output_db));
        self.mix.set(self.p.mix / 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{band_energy, dominant, peak, rms, run, sine, voice};

    fn apply(mut fx: impl Effect, input: &[f32]) -> Vec<f32> {
        fx.prepare(48_000, 1, 480);
        let mut s = input.to_vec();
        run(&mut fx, &mut s, 1);
        s
    }

    /// Energy at the harmonics of a pitch compared to the gaps between them.
    fn harmonicity(s: &[f32], pitch: f32) -> f32 {
        let (mut on, mut off) = (0.0, 0.0);
        for h in 2..12 {
            let f = pitch * h as f32;
            on += band_energy(s, 48_000, f - 6.0, f + 6.0);
            off += band_energy(s, 48_000, f + 0.5 * pitch - 6.0, f + 0.5 * pitch + 6.0);
        }
        on / off
    }

    #[test]
    fn fixed_pitch_robot_speaks_at_one_pitch() {
        let input = voice(48_000, 144_000);
        for freq_hz in [80.0, 120.0, 200.0] {
            let p = RobotParams {
                freq_hz,
                ..Default::default()
            };
            let s = apply(Robot::new(p), &input);
            assert!(harmonicity(&s[24_000..], freq_hz) > 100.0, "{freq_hz}");
            let level = rms(&s) / rms(&input);
            assert!((0.3..3.0).contains(&level), "{freq_hz}: {level}");
        }
    }

    #[test]
    fn ring_modulation_makes_sum_and_difference() {
        let p = RobotParams {
            mode: RobotMode::RingModulation,
            freq_hz: 100.0,
            mix: 100.0,
        };
        let s = apply(Robot::new(p), &sine(1000.0, 48_000, 65_536));
        assert!((dominant(&s, 48_000, 800.0, 1000.0) - 900.0).abs() < 0.5);
        assert!((dominant(&s, 48_000, 1000.0, 1200.0) - 1100.0).abs() < 0.5);
        assert!(
            band_energy(&s, 48_000, 980.0, 1020.0) < 1e-4 * band_energy(&s, 48_000, 880.0, 920.0)
        );
    }

    #[test]
    fn vocoder_sings_the_carrier_only_while_speaking() {
        let mut input = voice(48_000, 144_000);
        input[96_000..].fill(0.0);
        for carrier in Carrier::ALL {
            let p = VocoderParams {
                carrier: *carrier,
                sibilance: 0.0,
                freq_hz: 150.0,
                ..Default::default()
            };
            let s = apply(Vocoder::new(p), &input);
            if *carrier == Carrier::Saw {
                assert!(harmonicity(&s[24_000..90_000], 150.0) > 20.0);
            }
            let level = rms(&s[..96_000]) / rms(&input[..96_000]);
            assert!((0.2..4.0).contains(&level), "{carrier:?} {level}");
            assert!(
                peak(&s[130_000..]) < 1e-4,
                "{carrier:?} is silent after speech"
            );
        }
    }

    #[test]
    fn whisper_has_no_pitch_but_the_same_formants() {
        let input = voice(48_000, 144_000);
        let s = apply(Whisper::new(WhisperParams::default()), &input);
        // The generated voice wavers around 130 Hz; its second harmonic is clear, a whisper's is not.
        let tone = |s: &[f32]| {
            band_energy(&s[24_000..], 48_000, 245.0, 275.0)
                / band_energy(&s[24_000..], 48_000, 310.0, 340.0)
        };
        assert!(tone(&input) > 8.0, "{}", tone(&input));
        assert!(tone(&s) < 3.0, "{}", tone(&s));
        let formant = band_energy(&s[24_000..], 48_000, 500.0, 700.0)
            / band_energy(&s[24_000..], 48_000, 6000.0, 6200.0);
        assert!(formant > 10.0, "{formant}");
        let level = rms(&s) / rms(&input);
        assert!((0.2..2.0).contains(&level), "{level}");
    }
}
