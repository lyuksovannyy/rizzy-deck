//! Formant shifting without a pitch change.

use super::params_or_return;
use super::pitch::sample;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::delay::Align;
use crate::util::fft::{Envelope, Stft, scaled_size};
use crate::util::smooth::{SMOOTH_MS, Smoothed};

params! {
    /// Settings of [`FormantShift`].
    FormantShiftParams {
        /// Formant change: negative values make the speaker larger, positive ones smaller.
        semitones: num(0.0, -12.0, 12.0, "st", Linear) "Formants";
        /// Share of the changed signal.
        mix: num(100.0, 0.0, 100.0, "%", Linear) "Mix";
    }
}

/// Moves the resonances of a voice and leaves its pitch alone. Latency: 21 ms.
pub struct FormantShift {
    p: FormantShiftParams,
    engine: Option<(Stft, Envelope)>,
    magnitudes: Vec<f32>,
    channels: usize,
    align: Align,
    dry: Vec<f32>,
    mix: Smoothed,
}

impl FormantShift {
    /// Creates the effect.
    pub fn new(p: FormantShiftParams) -> Self {
        Self {
            engine: None,
            magnitudes: Vec::new(),
            channels: 0,
            align: Align::default(),
            dry: Vec::new(),
            mix: Smoothed::new(p.mix / 100.0),
            p,
        }
    }
}

impl Effect for FormantShift {
    fn prepare(&mut self, sample_rate: u32, channels: usize, max_block: usize) {
        self.channels = channels;
        if channels == 0 {
            self.engine = None;
            return;
        }
        let sr = sample_rate as f32;
        let size = scaled_size(1024, sr);
        self.engine = Some((Stft::new(channels, size, size / 4), Envelope::new(size, sr)));
        self.magnitudes = vec![0.0; size / 2 + 1];
        self.align = Align::new(channels, size);
        self.dry = vec![0.0; channels * max_block.max(1)];
        self.mix.prepare(sr, SMOOTH_MS);
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        let Some((stft, envelope)) = &mut self.engine else {
            return;
        };
        let magnitudes = &mut self.magnitudes;
        let ratio = (self.p.semitones / 12.0).exp2();
        for block in interleaved.chunks_mut(self.dry.len()) {
            let dry = &mut self.dry[..block.len()];
            for (d, x) in dry.iter_mut().zip(block.iter()) {
                *d = self.align.tick(*x);
            }
            stft.process(block, |_, spectrum| {
                if ratio == 1.0 {
                    return;
                }
                for (m, s) in magnitudes.iter_mut().zip(&*spectrum) {
                    *m = s.norm();
                }
                let env = envelope.estimate(magnitudes);
                for (k, s) in spectrum.iter_mut().enumerate() {
                    let change = sample(env, k as f32 / ratio) - env[k];
                    *s *= change.clamp(-5.0, 5.0).exp();
                }
            });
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
        self.engine.as_ref().map_or(0, |(stft, _)| stft.latency())
    }

    fn reset(&mut self) {
        if let Some((stft, _)) = &mut self.engine {
            stft.reset();
        }
        self.align.clear();
        self.mix.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, FormantShift).clone();
        self.mix.set(self.p.mix / 100.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{band_energy, dominant, run, voice};

    #[test]
    fn moves_formants_and_keeps_pitch() {
        let input = voice(48_000, 144_000);
        let shifted = |semitones| {
            let mut fx = FormantShift::new(FormantShiftParams {
                semitones,
                ..Default::default()
            });
            fx.prepare(48_000, 1, 480);
            let mut s = input.clone();
            run(&mut fx, &mut s, 1);
            s
        };
        let ratio = |s: &[f32]| {
            band_energy(&s[24_000..], 48_000, 800.0, 1100.0)
                / band_energy(&s[24_000..], 48_000, 450.0, 750.0)
        };
        let (down, same, up) = (shifted(-7.0), shifted(0.0), shifted(7.0));
        assert!(
            ratio(&up) > 2.0 * ratio(&same),
            "{} {}",
            ratio(&up),
            ratio(&same)
        );
        assert!(ratio(&down) < ratio(&same));
        let pitch = |s: &[f32]| dominant(&s[24_000..], 48_000, 100.0, 170.0);
        assert!((pitch(&up) / pitch(&same) - 1.0).abs() < 0.02);
    }
}
