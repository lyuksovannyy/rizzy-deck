//! Distortion, bitcrusher and device voicings (telephone, radio, megaphone, ...).

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::biquad::{Biquad, Coeffs, Shape, butterworth_q};
use crate::util::delay::Align;
use crate::util::osc::Noise;
use crate::util::oversample::Oversampler;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use crate::util::{db_to_gain, flush, time_coeff};

choice_enum! {
    /// Curve of a [`Distortion`].
    DistortionKind {
        /// Smooth saturation.
        Soft = "Soft",
        /// Straight clipping.
        Hard = "Hard",
        /// Asymmetric saturation with even overtones.
        Tube = "Tube",
        /// Nearly square, with a gate-like edge.
        Fuzz = "Fuzz",
        /// Folds the wave back at the limits.
        Fold = "Foldback",
    }
}

params! {
    /// Settings of [`Distortion`].
    DistortionParams {
        /// Curve.
        kind: choice(DistortionKind, Soft) "Type";
        /// Gain into the curve.
        drive_db: num(18.0, 0.0, 60.0, "dB", Linear) "Drive";
        /// Low-pass after the curve.
        tone_hz: num(8000.0, 500.0, 20000.0, "Hz", Log) "Tone";
        /// Volume of the distorted signal.
        output_db: num(-6.0, -36.0, 12.0, "dB", Linear) "Output";
        /// Share of the distorted signal.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Where `tube` puts its operating point.
const TUBE_BIAS: f32 = 0.35;

#[inline]
fn shape(kind: DistortionKind, x: f32) -> f32 {
    match kind {
        DistortionKind::Soft => x.tanh(),
        DistortionKind::Hard => x.clamp(-1.0, 1.0),
        DistortionKind::Tube => (x + TUBE_BIAS).tanh() - TUBE_BIAS.tanh(),
        DistortionKind::Fuzz => x.signum() * (1.0 - (-3.0 * x.abs()).exp()),
        DistortionKind::Fold => (x * std::f32::consts::FRAC_PI_2).sin(),
    }
}

/// A waveshaper at four times the sample rate, with a tone control and an offset blocker.
#[derive(Debug)]
pub struct Distortion {
    p: DistortionParams,
    sample_rate: f32,
    shapers: Vec<Oversampler>,
    tone: Biquad,
    dc: Biquad,
    align: Align,
    drive: Smoothed,
    output: Smoothed,
    mix: Smoothed,
}

impl Distortion {
    /// Creates the effect.
    pub fn new(p: DistortionParams) -> Self {
        Self {
            sample_rate: 0.0,
            shapers: Vec::new(),
            tone: Biquad::new(),
            dc: Biquad::new(),
            align: Align::default(),
            drive: Smoothed::new(db_to_gain(p.drive_db)),
            output: Smoothed::new(db_to_gain(p.output_db)),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }

    fn retune(&mut self) {
        let sr = f64::from(self.sample_rate);
        self.tone.set(Coeffs::design(
            Shape::LowPass,
            sr,
            f64::from(self.p.tone_hz),
            0.707,
            0.0,
        ));
        self.dc
            .set(Coeffs::design(Shape::HighPass1, sr, 15.0, 0.707, 0.0));
        self.drive.set(db_to_gain(self.p.drive_db));
        self.output.set(db_to_gain(self.p.output_db));
        self.mix.set(self.p.mix / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 3] {
        [&mut self.drive, &mut self.output, &mut self.mix]
    }
}

impl Effect for Distortion {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        let sr = self.sample_rate;
        self.shapers = vec![Oversampler::new(); channels];
        self.align = Align::new(channels, Oversampler::LATENCY);
        self.tone.prepare(sr, channels);
        self.dc.prepare(sr, channels);
        self.smoothers()
            .into_iter()
            .for_each(|s| s.prepare(sr, SMOOTH_MS));
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.shapers.is_empty() {
            return;
        }
        let kind = self.p.kind;
        for frame in interleaved.chunks_exact_mut(self.shapers.len()) {
            self.tone.advance();
            self.dc.advance();
            let drive = self.drive.next();
            let output = self.output.next();
            let mix = self.mix.next();
            for (ch, (x, shaper)) in frame.iter_mut().zip(&mut self.shapers).enumerate() {
                let y = shaper.process(*x * drive, |v| shape(kind, v));
                let y = self.dc.tick(ch, f64::from(y));
                let y = self.tone.tick(ch, y) as f32 * output;
                let dry = self.align.tick(*x);
                *x = dry + (y - dry) * mix;
            }
        }
        self.tone.flush();
        self.dc.flush();
    }

    fn latency_samples(&self) -> usize {
        Oversampler::LATENCY
    }

    fn reset(&mut self) {
        self.shapers.iter_mut().for_each(Oversampler::reset);
        self.align.clear();
        self.tone.reset();
        self.dc.reset();
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        // The curve cannot glide; see `EffectConfig::needs_rebuild`.
        self.p = DistortionParams {
            kind: self.p.kind,
            ..params_or_return!(config, Distortion).clone()
        };
        self.retune();
    }
}

params! {
    /// Settings of [`Bitcrusher`].
    BitcrusherParams {
        /// Resolution. Fractions are allowed.
        bits: num(8.0, 1.0, 16.0, "bit", Linear) "Bits";
        /// Sample rate of the result.
        rate_hz: num(11025.0, 200.0, 48000.0, "Hz", Log) "Sample Rate";
        /// Share of the crushed signal.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Reduces bits and sample rate, with all the aliasing that belongs to it.
#[derive(Debug)]
pub struct Bitcrusher {
    channels: usize,
    sample_rate: f32,
    held: Vec<f32>,
    /// Turns until the next sample is taken.
    phase: f32,
    bits: Smoothed,
    rate: Smoothed,
    mix: Smoothed,
}

impl Bitcrusher {
    /// Creates the effect.
    pub fn new(p: BitcrusherParams) -> Self {
        Self {
            channels: 0,
            sample_rate: 0.0,
            held: Vec::new(),
            phase: 1.0,
            bits: Smoothed::new(p.bits),
            rate: Smoothed::new(p.rate_hz),
            mix: Smoothed::new(p.mix / 100.0),
        }
    }
}

impl Effect for Bitcrusher {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.held = vec![0.0; channels];
        for s in [&mut self.bits, &mut self.rate, &mut self.mix] {
            s.prepare(self.sample_rate, SMOOTH_MS);
        }
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        for frame in interleaved.chunks_exact_mut(self.channels) {
            // Half the number of steps between -1 and 1.
            let levels = (self.bits.next() - 1.0).exp2();
            let mix = self.mix.next();
            self.phase += self.rate.next() / self.sample_rate;
            if self.phase >= 1.0 {
                self.phase = self.phase.fract();
                for (h, x) in self.held.iter_mut().zip(frame.iter()) {
                    *h = (x * levels).round() / levels;
                }
            }
            for (x, h) in frame.iter_mut().zip(&self.held) {
                *x += (h - *x) * mix;
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.held.fill(0.0);
        self.phase = 1.0;
        for s in [&mut self.bits, &mut self.rate, &mut self.mix] {
            s.finish();
        }
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Bitcrusher);
        self.bits.set(p.bits);
        self.rate.set(p.rate_hz);
        self.mix.set(p.mix / 100.0);
    }
}

choice_enum! {
    /// Device a [`Voicing`] imitates.
    VoicingStyle {
        /// A phone line: 300 to 3400 Hz.
        Telephone = "Telephone",
        /// A small AM radio.
        Radio = "Radio",
        /// A megaphone with a honking horn.
        Megaphone = "Megaphone",
        /// A two-way radio: narrow and strongly clipped.
        WalkieTalkie = "Walkie-talkie",
        /// A door intercom.
        Intercom = "Intercom",
        /// A record from the 1920s.
        Gramophone = "Gramophone",
        /// Station announcements over a large horn system.
        PublicAddress = "Public address",
    }
}

params! {
    /// Settings of [`Voicing`].
    VoicingParams {
        /// Device.
        style: choice(VoicingStyle, Telephone) "Device";
        /// Extra gain into the device's saturation.
        drive_db: num(0.0, -12.0, 24.0, "dB", Linear) "Drive";
        /// Volume of the hiss. The lowest value turns it off.
        noise_db: num(-60.0, -90.0, -20.0, "dB", Linear) "Noise";
        /// Volume of the result.
        output_db: num(0.0, -24.0, 24.0, "dB", Linear) "Output";
        /// Share of the processed signal.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Fixed properties of a device.
struct Device {
    low_hz: f32,
    high_hz: f32,
    /// Resonances as frequency, gain in dB and Q.
    peaks: [(f32, f32, f32); 2],
    drive_db: f32,
    /// How unevenly the device clips: 0 is symmetric.
    bias: f32,
    /// Strength of the built-in leveling, 0 to 1.
    leveling: f32,
    makeup_db: f32,
}

fn device(style: VoicingStyle) -> Device {
    let d = |low_hz, high_hz, peaks, drive_db, bias, leveling, makeup_db| Device {
        low_hz,
        high_hz,
        peaks,
        drive_db,
        bias,
        leveling,
        makeup_db,
    };
    match style {
        VoicingStyle::Telephone => d(
            300.0,
            3400.0,
            [(1200.0, 3.0, 1.0), (2500.0, 5.0, 1.5)],
            6.0,
            0.05,
            0.4,
            -3.0,
        ),
        VoicingStyle::Radio => d(
            250.0,
            4500.0,
            [(900.0, 3.0, 0.9), (2600.0, 3.0, 1.2)],
            9.0,
            0.15,
            0.6,
            -5.0,
        ),
        VoicingStyle::Megaphone => d(
            450.0,
            5000.0,
            [(1100.0, 9.0, 2.5), (2300.0, 7.0, 3.0)],
            14.0,
            0.25,
            0.5,
            -6.0,
        ),
        VoicingStyle::WalkieTalkie => d(
            450.0,
            2900.0,
            [(1500.0, 7.0, 1.4), (2400.0, 3.0, 2.0)],
            22.0,
            0.1,
            0.8,
            -8.0,
        ),
        VoicingStyle::Intercom => d(
            350.0,
            3800.0,
            [(700.0, 6.0, 3.0), (1900.0, 5.0, 3.0)],
            8.0,
            0.1,
            0.4,
            -4.0,
        ),
        VoicingStyle::Gramophone => d(
            280.0,
            3200.0,
            [(800.0, 7.0, 3.5), (1700.0, 6.0, 4.0)],
            7.0,
            0.3,
            0.3,
            -5.0,
        ),
        VoicingStyle::PublicAddress => d(
            220.0,
            6000.0,
            [(500.0, 4.0, 1.5), (1800.0, 6.0, 1.5)],
            8.0,
            0.1,
            0.5,
            -5.0,
        ),
    }
}

/// Bandwidth, resonances, saturation and hiss of a device.
#[derive(Debug)]
pub struct Voicing {
    p: VoicingParams,
    sample_rate: f32,
    /// Two high-pass and two low-pass sections before the shaper, two resonances after them.
    before: [Biquad; 6],
    /// Band limit after the shaper.
    after: [Biquad; 2],
    shapers: Vec<Oversampler>,
    align: Align,
    noise: Noise,
    envelope: f32,
    bias: Smoothed,
    leveling: Smoothed,
    drive: Smoothed,
    hiss: Smoothed,
    output: Smoothed,
    mix: Smoothed,
}

impl Voicing {
    /// Creates the effect.
    pub fn new(p: VoicingParams) -> Self {
        Self {
            sample_rate: 0.0,
            before: std::array::from_fn(|_| Biquad::new()),
            after: std::array::from_fn(|_| Biquad::new()),
            shapers: Vec::new(),
            align: Align::default(),
            noise: Noise::new(0x51ed),
            envelope: 0.0,
            bias: Smoothed::new(0.0),
            leveling: Smoothed::new(0.0),
            drive: Smoothed::new(1.0),
            hiss: Smoothed::new(0.0),
            output: Smoothed::new(1.0),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }

    fn retune(&mut self) {
        let dev = device(self.p.style);
        let sr = f64::from(self.sample_rate);
        for i in 0..2 {
            let q = butterworth_q(2, i);
            let low = Coeffs::design(Shape::HighPass, sr, f64::from(dev.low_hz), q, 0.0);
            let high = Coeffs::design(Shape::LowPass, sr, f64::from(dev.high_hz), q, 0.0);
            self.before[i].set(low);
            self.before[2 + i].set(high);
            self.after[i].set(high);
            let (f, g, q) = dev.peaks[i];
            self.before[4 + i].set(Coeffs::design(
                Shape::Peaking,
                sr,
                f64::from(f),
                f64::from(q),
                f64::from(g),
            ));
        }
        self.bias.set(dev.bias);
        self.leveling.set(dev.leveling);
        self.drive.set(db_to_gain(dev.drive_db + self.p.drive_db));
        self.hiss.set(if self.p.noise_db <= -90.0 {
            0.0
        } else {
            db_to_gain(self.p.noise_db)
        });
        self.output
            .set(db_to_gain(dev.makeup_db + self.p.output_db));
        self.mix.set(self.p.mix / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 6] {
        [
            &mut self.bias,
            &mut self.leveling,
            &mut self.drive,
            &mut self.hiss,
            &mut self.output,
            &mut self.mix,
        ]
    }
}

impl Effect for Voicing {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        let sr = self.sample_rate;
        for f in self.before.iter_mut().chain(&mut self.after) {
            f.prepare(sr, channels);
        }
        self.shapers = vec![Oversampler::new(); channels];
        self.align = Align::new(channels, Oversampler::LATENCY);
        self.smoothers()
            .into_iter()
            .for_each(|s| s.prepare(sr, SMOOTH_MS));
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.shapers.is_empty() {
            return;
        }
        let release = time_coeff(0.12, self.sample_rate);
        let attack = time_coeff(0.004, self.sample_rate);
        for frame in interleaved.chunks_exact_mut(self.shapers.len()) {
            for f in self.before.iter_mut().chain(&mut self.after) {
                f.advance();
            }
            let bias = self.bias.next();
            let leveling = self.leveling.next();
            let drive = self.drive.next();
            // Uniform noise has an RMS of 1/sqrt(3).
            let hiss = self.noise.next() * self.hiss.next() * 1.732;
            let output = self.output.next();
            let mix = self.mix.next();
            let level = frame.iter().fold(0.0f32, |p, x| p.max(x.abs()));
            let coeff = if level > self.envelope {
                attack
            } else {
                release
            };
            self.envelope = flush(level + (self.envelope - level) * coeff);
            // Pulls the level towards -12 dBFS, like the simple AGC of such devices.
            let level_gain = (0.25 / self.envelope.max(0.02)).powf(leveling);
            for (ch, (x, shaper)) in frame.iter_mut().zip(&mut self.shapers).enumerate() {
                let mut y = f64::from(*x * level_gain);
                for f in &mut self.before {
                    y = f.tick(ch, y);
                }
                let y = y as f32 * drive;
                let mut y =
                    f64::from(shaper.process(y, |v| (v + bias).tanh() - bias.tanh()) + hiss);
                for f in &mut self.after {
                    y = f.tick(ch, y);
                }
                let dry = self.align.tick(*x);
                *x = dry + (y as f32 * output - dry) * mix;
            }
        }
        for f in self.before.iter_mut().chain(&mut self.after) {
            f.flush();
        }
    }

    fn latency_samples(&self) -> usize {
        Oversampler::LATENCY
    }

    fn reset(&mut self) {
        for f in self.before.iter_mut().chain(&mut self.after) {
            f.reset();
        }
        self.shapers.iter_mut().for_each(Oversampler::reset);
        self.align.clear();
        self.envelope = 0.0;
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Voicing).clone();
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{band_energy, gain_at, peak, run, sine};

    #[test]
    fn distortion_adds_the_right_overtones() {
        for kind in DistortionKind::ALL {
            let mut fx = Distortion::new(DistortionParams {
                kind: *kind,
                ..Default::default()
            });
            fx.prepare(48_000, 1, 480);
            let mut s: Vec<f32> = sine(1000.0, 48_000, 65_536)
                .iter()
                .map(|x| x * 0.4)
                .collect();
            run(&mut fx, &mut s, 1);
            let s = &s[4096..];
            let at = |f: f32| band_energy(s, 48_000, f - 100.0, f + 100.0);
            assert!(at(3000.0) / at(1000.0) > 1e-3, "{kind:?} has odd overtones");
            let even = at(2000.0) / at(1000.0);
            assert_eq!(
                even > 1e-3,
                *kind == DistortionKind::Tube,
                "{kind:?} even: {even}"
            );
            assert!(peak(s) < 1.5);
        }
    }

    #[test]
    fn distortion_aliases_little() {
        let mut fx = Distortion::new(DistortionParams {
            tone_hz: 20_000.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(7000.0, 48_000, 65_536);
        run(&mut fx, &mut s, 1);
        // The third overtone (28 kHz) would fold back to 20 kHz, the fifth (35 kHz) to 13 kHz.
        let alias = band_energy(&s[4096..], 48_000, 12_800.0, 13_200.0);
        let tone = band_energy(&s[4096..], 48_000, 6800.0, 7200.0);
        assert!(10.0 * (alias / tone).log10() < -50.0);
    }

    #[test]
    fn bitcrusher_quantizes_and_holds() {
        let mut fx = Bitcrusher::new(BitcrusherParams {
            bits: 3.0,
            rate_hz: 12_000.0,
            mix: 100.0,
        });
        fx.prepare(48_000, 1, 480);
        let mut s = sine(200.0, 48_000, 4800);
        run(&mut fx, &mut s, 1);
        assert!(s.iter().all(|x| (x * 4.0 - (x * 4.0).round()).abs() < 1e-6));
        let changes = s.windows(2).enumerate().filter(|(_, w)| w[0] != w[1]);
        let positions: Vec<usize> = changes.map(|(i, _)| i % 4).collect();
        assert!(positions.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn voicings_limit_the_band() {
        for style in VoicingStyle::ALL {
            let make = || {
                let mut fx = Voicing::new(VoicingParams {
                    style: *style,
                    noise_db: -90.0,
                    ..Default::default()
                });
                fx.prepare(48_000, 2, 480);
                fx
            };
            let middle = gain_at(&mut make(), 1300.0);
            assert!(gain_at(&mut make(), 60.0) < middle - 20.0, "{style:?}");
            assert!(gain_at(&mut make(), 12_000.0) < middle - 30.0, "{style:?}");
            assert!((-6.0..24.0).contains(&middle), "{style:?} {middle}");
        }
    }
}
