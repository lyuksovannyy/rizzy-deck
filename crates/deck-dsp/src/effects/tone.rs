//! Bass enhancer, exciter and headphone crossfeed.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::biquad::{Biquad, Coeffs, Shape};
use crate::util::db_to_gain;
use crate::util::delay::Align;
use crate::util::oversample::Oversampler;
use crate::util::smooth::{SMOOTH_MS, Smoothed};
use std::f64::consts::FRAC_1_SQRT_2;

fn butterworth(shape: Shape, sample_rate: f32, freq: f32) -> Coeffs {
    Coeffs::design(
        shape,
        f64::from(sample_rate),
        f64::from(freq),
        FRAC_1_SQRT_2,
        0.0,
    )
}

params! {
    /// Settings of [`BassEnhancer`].
    BassEnhancerParams {
        /// Upper end of the bass range.
        freq_hz: num(110.0, 40.0, 300.0, "Hz", Log) "Frequency";
        /// Boost of the bass itself.
        boost_db: num(3.0, 0.0, 15.0, "dB", Linear) "Boost";
        /// Amount of added overtones. The ear hears them as the bass note, even on speakers that
        /// cannot play it.
        harmonics: num(35.0, 0.0, 100.0, "%", Linear) "Harmonics";
        /// Highest overtone frequency.
        ceiling_hz: num(500.0, 150.0, 2000.0, "Hz", Log) "Harmonics Up To";
    }
}

/// Boosts the bass and adds overtones to it.
#[derive(Debug)]
pub struct BassEnhancer {
    p: BassEnhancerParams,
    sample_rate: f32,
    channels: usize,
    low: Biquad,
    /// Keeps the overtones and removes the fundamental and the offset of the rectifier.
    harmonics_high: Biquad,
    harmonics_low: Biquad,
    /// Slow envelope that makes the overtones follow the level of the bass.
    envelopes: Vec<f32>,
    boost: Smoothed,
    amount: Smoothed,
}

impl BassEnhancer {
    /// Creates the effect.
    pub fn new(p: BassEnhancerParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: 0,
            low: Biquad::new(),
            harmonics_high: Biquad::new(),
            harmonics_low: Biquad::new(),
            envelopes: Vec::new(),
            boost: Smoothed::new(db_to_gain(p.boost_db) - 1.0),
            amount: Smoothed::new(p.harmonics / 100.0),
            p,
        }
    }

    fn retune(&mut self) {
        let sr = self.sample_rate;
        self.low
            .set(butterworth(Shape::LowPass, sr, self.p.freq_hz));
        self.harmonics_high
            .set(butterworth(Shape::HighPass, sr, self.p.freq_hz));
        self.harmonics_low
            .set(butterworth(Shape::LowPass, sr, self.p.ceiling_hz));
        self.boost.set(db_to_gain(self.p.boost_db) - 1.0);
        self.amount.set(self.p.harmonics / 100.0);
    }

    fn filters(&mut self) -> [&mut Biquad; 3] {
        [
            &mut self.low,
            &mut self.harmonics_high,
            &mut self.harmonics_low,
        ]
    }
}

impl Effect for BassEnhancer {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        let sr = self.sample_rate;
        for f in self.filters() {
            f.prepare(sr, channels);
        }
        self.envelopes = vec![0.0; channels];
        self.boost.prepare(sr, SMOOTH_MS);
        self.amount.prepare(sr, SMOOTH_MS);
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let release = crate::util::time_coeff(0.05, self.sample_rate);
        for frame in interleaved.chunks_exact_mut(self.channels) {
            for f in self.filters() {
                f.advance();
            }
            let boost = self.boost.next();
            let amount = self.amount.next();
            for (ch, x) in frame.iter_mut().enumerate() {
                let bass = self.low.tick(ch, f64::from(*x)) as f32;
                let env = &mut self.envelopes[ch];
                *env = crate::util::flush(bass.abs().max(*env * release));
                let mut harmonics = 0.0;
                if *env > 1e-6 {
                    // Shaping the normalized wave gives the same mix of even and odd overtones at
                    // every volume; scaling back keeps the level.
                    let n = bass / *env;
                    harmonics = (1.5 * n.abs() + (2.5 * n).tanh() - n) * *env;
                }
                let h = self.harmonics_high.tick(ch, f64::from(harmonics));
                let h = self.harmonics_low.tick(ch, h) as f32;
                *x += bass * boost + h * amount;
            }
        }
        for f in self.filters() {
            f.flush();
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        for f in self.filters() {
            f.reset();
        }
        self.envelopes.fill(0.0);
        self.boost.finish();
        self.amount.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, BassEnhancer).clone();
        self.retune();
    }
}

params! {
    /// Settings of [`Exciter`].
    ExciterParams {
        /// Start of the range that gets overtones.
        freq_hz: num(3500.0, 1000.0, 10000.0, "Hz", Log) "Frequency";
        /// How hard the overtones are driven.
        drive_db: num(12.0, 0.0, 36.0, "dB", Linear) "Drive";
        /// Amount added to the signal.
        amount: num(25.0, 0.0, 100.0, "%", Linear) "Amount";
        /// Balance between odd (0, bright) and even (100, warm) overtones.
        warmth: num(40.0, 0.0, 100.0, "%", Linear) "Warmth";
    }
}

/// Adds overtones to the treble, computed at four times the sample rate.
#[derive(Debug)]
pub struct Exciter {
    p: ExciterParams,
    sample_rate: f32,
    input: Biquad,
    output: Biquad,
    shapers: Vec<Oversampler>,
    align: Align,
    drive: Smoothed,
    amount: Smoothed,
    warmth: Smoothed,
}

impl Exciter {
    /// Creates the effect.
    pub fn new(p: ExciterParams) -> Self {
        Self {
            sample_rate: 0.0,
            input: Biquad::new(),
            output: Biquad::new(),
            shapers: Vec::new(),
            align: Align::default(),
            drive: Smoothed::new(db_to_gain(p.drive_db)),
            amount: Smoothed::new(p.amount / 100.0),
            warmth: Smoothed::new(p.warmth / 100.0),
            p,
        }
    }

    fn retune(&mut self) {
        let c = butterworth(Shape::HighPass, self.sample_rate, self.p.freq_hz);
        self.input.set(c);
        self.output.set(c);
        self.drive.set(db_to_gain(self.p.drive_db));
        self.amount.set(self.p.amount / 100.0);
        self.warmth.set(self.p.warmth / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 3] {
        [&mut self.drive, &mut self.amount, &mut self.warmth]
    }
}

impl Effect for Exciter {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        let sr = self.sample_rate;
        self.input.prepare(sr, channels);
        self.output.prepare(sr, channels);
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
        for frame in interleaved.chunks_exact_mut(self.shapers.len()) {
            self.input.advance();
            self.output.advance();
            let drive = self.drive.next();
            let amount = self.amount.next();
            let warmth = self.warmth.next();
            for (ch, (x, shaper)) in frame.iter_mut().zip(&mut self.shapers).enumerate() {
                let high = self.input.tick(ch, f64::from(*x)) as f32 * drive;
                let y = shaper.process(high, |v| {
                    let odd = v.tanh();
                    let even = odd * odd;
                    (odd + (even - odd) * warmth) * 0.5
                });
                let y = self.output.tick(ch, f64::from(y)) as f32;
                *x = self.align.tick(*x) + y * amount;
            }
        }
        self.input.flush();
        self.output.flush();
    }

    fn latency_samples(&self) -> usize {
        Oversampler::LATENCY
    }

    fn reset(&mut self) {
        self.input.reset();
        self.output.reset();
        self.shapers.iter_mut().for_each(Oversampler::reset);
        self.align.clear();
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Exciter).clone();
        self.retune();
    }
}

params! {
    /// Settings of [`Crossfeed`].
    CrossfeedParams {
        /// Frequencies below this one cross over, as they bend around the head.
        cutoff_hz: num(700.0, 300.0, 2000.0, "Hz", Log) "Cutoff";
        /// Volume difference between the near and the far ear at low frequencies. Smaller values
        /// are a stronger effect.
        feed_db: num(6.0, 1.0, 15.0, "dB", Linear) "Separation";
    }
}

/// Mixes a low-passed, slightly later copy of each channel into the other one.
///
/// Mono content keeps its level at every frequency; streams with fewer than two channels pass
/// unchanged.
#[derive(Debug)]
pub struct Crossfeed {
    p: CrossfeedParams,
    channels: usize,
    sample_rate: f32,
    /// Low-pass on the side signal; mid passes unchanged.
    low: Biquad,
    gain: Smoothed,
}

impl Crossfeed {
    /// Creates the effect.
    pub fn new(p: CrossfeedParams) -> Self {
        Self {
            channels: 0,
            sample_rate: 0.0,
            low: Biquad::new(),
            gain: Smoothed::new(side_cut(p.feed_db)),
            p,
        }
    }
}

/// Share of the low-frequency side signal to remove so that a sound on one side is `feed_db`
/// louder in the near ear than in the far one.
fn side_cut(feed_db: f32) -> f32 {
    let far = db_to_gain(-feed_db);
    // near = (1 + s) / 2, far = (1 - s) / 2, with s the side gain.
    1.0 - (1.0 - far) / (1.0 + far)
}

impl Effect for Crossfeed {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.low.prepare(self.sample_rate, 1);
        self.low.set(butterworth(
            Shape::LowPass1,
            self.sample_rate,
            self.p.cutoff_hz,
        ));
        self.gain.prepare(self.sample_rate, SMOOTH_MS);
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels < 2 {
            return;
        }
        for frame in interleaved.chunks_exact_mut(self.channels) {
            self.low.advance();
            // In mid/side form, crossfeed is a reduction of the low-frequency side signal. The
            // phase shift of the low-pass is what delays the far ear.
            let side = 0.5 * (frame[0] - frame[1]);
            let cut = self.low.tick(0, f64::from(side)) as f32 * self.gain.next();
            frame[0] -= cut;
            frame[1] += cut;
        }
        self.low.flush();
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.low.reset();
        self.gain.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Crossfeed).clone();
        self.low.set(butterworth(
            Shape::LowPass1,
            self.sample_rate,
            self.p.cutoff_hz,
        ));
        self.gain.set(side_cut(self.p.feed_db));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{band_energy, channel, gain_at, rms, run, sine, spread};

    #[test]
    fn bass_enhancer_boosts_and_adds_overtones() {
        let mut fx = BassEnhancer::new(BassEnhancerParams {
            harmonics: 0.0,
            boost_db: 6.0,
            ..Default::default()
        });
        fx.prepare(48_000, 2, 480);
        assert!((gain_at(&mut fx, 25.0) - 6.0).abs() < 0.4);
        assert!(gain_at(&mut fx, 3000.0).abs() < 0.1);

        let mut fx = BassEnhancer::new(BassEnhancerParams {
            harmonics: 100.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(50.0, 48_000, 65_536).iter().map(|x| x * 0.2).collect();
        run(&mut fx, &mut s, 1);
        let overtones = band_energy(&s, 48_000, 90.0, 400.0);
        let fundamental = band_energy(&s, 48_000, 30.0, 70.0);
        assert!(
            overtones / fundamental > 0.01,
            "{}",
            overtones / fundamental
        );
    }

    #[test]
    fn exciter_creates_new_treble() {
        let mut fx = Exciter::new(ExciterParams {
            amount: 100.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(5000.0, 48_000, 65_536)
            .iter()
            .map(|x| x * 0.3)
            .collect();
        run(&mut fx, &mut s, 1);
        assert!(
            band_energy(&s, 48_000, 9500.0, 15_500.0)
                > 1e-3 * band_energy(&s, 48_000, 4500.0, 5500.0)
        );
        // Low tones are left alone.
        let mut fx = Exciter::new(ExciterParams::default());
        fx.prepare(48_000, 2, 480);
        assert!(gain_at(&mut fx, 100.0).abs() < 0.05);
    }

    #[test]
    fn crossfeed_moves_lows_across() {
        let one_sided = |freq| {
            let mut fx = Crossfeed::new(CrossfeedParams::default());
            fx.prepare(48_000, 2, 480);
            let mut s: Vec<f32> = sine(freq, 48_000, 48_000)
                .iter()
                .flat_map(|x| [*x, 0.0])
                .collect();
            run(&mut fx, &mut s, 2);
            let (l, r) = (channel(&s, 2, 0), channel(&s, 2, 1));
            20.0 * (rms(&l[24_000..]) / rms(&r[24_000..])).log10()
        };
        assert!((one_sided(30.0) - 6.0).abs() < 0.3);
        assert!(one_sided(10_000.0) > 25.0);
        let mut fx = Crossfeed::new(CrossfeedParams::default());
        fx.prepare(48_000, 2, 480);
        let mono = spread(&sine(300.0, 48_000, 4800), 2);
        let mut s = mono.clone();
        run(&mut fx, &mut s, 2);
        assert_eq!(s, mono);
    }
}
