//! Algorithmic reverb: an eight-line feedback delay network behind a diffuser.
//!
//! Four all-pass filters per side smear the input into dense early reflections. They feed eight
//! delay lines that are mixed by a Householder matrix, which keeps the energy, so the decay time is
//! set exactly by one gain per line. A one-pole filter in every line lets the treble die sooner,
//! and a slow, slight modulation of the line lengths prevents metallic ringing.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::delay::DelayLine;
use crate::util::flush;
use crate::util::smooth::{SMOOTH_MS, Smoothed};

params! {
    /// Settings of [`Reverb`].
    ReverbParams {
        /// Time until the tail has fallen by 60 dB.
        decay_s: num(1.8, 0.1, 20.0, "s", Log) "Decay";
        /// Size of the room: the spacing of the reflections.
        size: num(60.0, 5.0, 100.0, "%", Linear) "Size";
        /// Gap between the dry sound and the reverb.
        predelay_ms: num(12.0, 0.0, 250.0, "ms", Linear) "Pre-delay";
        /// How much faster the treble decays.
        damping: num(45.0, 0.0, 100.0, "%", Linear) "Damping";
        /// Removes low frequencies from the reverb.
        low_cut_hz: num(120.0, 20.0, 1000.0, "Hz", Log) "Low Cut";
        /// Stereo width of the reverb: 0 is mono.
        width: num(100.0, 0.0, 100.0, "%", Linear) "Width";
        /// Volume of the reverb.
        wet: num(25.0, 0.0, 100.0, "%", Linear) "Wet";
        /// Volume of the dry signal.
        dry: num(100.0, 0.0, 100.0, "%", Linear) "Dry";
    }
}

const LINES: usize = 8;
/// Line lengths at full size, in milliseconds. Their ratios avoid common echoes.
const LINE_MS: [f32; LINES] = [43.7, 50.9, 58.1, 66.7, 73.3, 81.1, 89.9, 99.1];
/// Diffuser lengths in milliseconds, left and right.
const DIFFUSER_MS: [[f32; 4]; 2] = [[4.77, 3.59, 12.73, 9.31], [5.03, 3.37, 13.31, 8.83]];
const DIFFUSION: [f32; 4] = [0.75, 0.75, 0.625, 0.625];
/// Depth of the line modulation in milliseconds.
const WOBBLE_MS: f32 = 0.12;
/// Smallest `size` still leaves this share of the full line length.
const MIN_SCALE: f32 = 0.12;

fn scale(size: f32) -> f32 {
    MIN_SCALE + (1.0 - MIN_SCALE) * size / 100.0
}

/// The reverb. Mono streams get the average of both outputs; channels past the second repeat them.
#[derive(Debug)]
pub struct Reverb {
    p: ReverbParams,
    sample_rate: f32,
    channels: usize,
    predelay: [DelayLine; 2],
    predelay_samples: Smoothed,
    diffusers: [[(DelayLine, usize); 4]; 2],
    lines: [DelayLine; LINES],
    size: Smoothed,
    /// Logarithm of the decay time.
    decay: Smoothed,
    gains: [f32; LINES],
    damping: Smoothed,
    damp_state: [f32; LINES],
    low_cut: f32,
    low_state: [f32; 2],
    /// Quadrature oscillator (cosine, sine) and its rotation per sample.
    lfo: (f32, f32),
    lfo_step: (f32, f32),
    width: Smoothed,
    wet: Smoothed,
    dry: Smoothed,
}

impl Reverb {
    /// Creates the effect.
    pub fn new(p: ReverbParams) -> Self {
        Self {
            predelay: Default::default(),
            predelay_samples: Smoothed::new(0.0),
            diffusers: Default::default(),
            lines: Default::default(),
            size: Smoothed::new(scale(p.size)),
            decay: Smoothed::new(p.decay_s.ln()),
            gains: [0.0; LINES],
            damping: Smoothed::new(0.0),
            damp_state: [0.0; LINES],
            low_cut: 0.0,
            low_state: [0.0; 2],
            lfo: (1.0, 0.0),
            lfo_step: (1.0, 0.0),
            width: Smoothed::new(p.width / 100.0),
            wet: Smoothed::new(p.wet / 100.0),
            dry: Smoothed::new(p.dry / 100.0),
            sample_rate: 0.0,
            channels: 0,
            p,
        }
    }

    fn retune(&mut self) {
        let sr = self.sample_rate;
        self.predelay_samples
            .set(self.p.predelay_ms * 0.001 * sr + 1.0);
        self.size.set(scale(self.p.size));
        self.decay.set(self.p.decay_s.ln());
        // Quadratic, so the middle of the control is a natural room.
        let d = self.p.damping / 100.0;
        self.damping.set(0.9 * d * d + 0.05 * d);
        self.low_cut = 1.0 - (-std::f32::consts::TAU * self.p.low_cut_hz / sr).exp();
        self.width.set(self.p.width / 100.0);
        self.wet.set(self.p.wet / 100.0);
        self.dry.set(self.p.dry / 100.0);
        let step = std::f32::consts::TAU * 0.6 / sr;
        self.lfo_step = (step.cos(), step.sin());
    }

    /// Feedback gain per line for the wanted decay time at the current size.
    fn update_gains(&mut self) {
        let scale = self.size.value();
        let decay = self.decay.value().exp();
        for (g, ms) in self.gains.iter_mut().zip(LINE_MS) {
            *g = 10f32.powf(-3.0 * ms * 0.001 * scale / decay);
        }
    }
}

impl Effect for Reverb {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        let sr = sample_rate as f32;
        self.sample_rate = sr;
        self.channels = channels;
        let ms = |v: f32| (v * 0.001 * sr).ceil() as usize + 4;
        self.predelay = std::array::from_fn(|_| DelayLine::new(ms(250.0)));
        self.diffusers = DIFFUSER_MS.map(|side| {
            side.map(|v| {
                let len = (v * 0.001 * sr).round().max(1.0) as usize;
                (DelayLine::new(len), len)
            })
        });
        self.lines = LINE_MS.map(|v| DelayLine::new(ms(v + 2.0 * WOBBLE_MS)));
        self.size.prepare(sr, 200.0);
        self.decay.prepare(sr, 50.0);
        self.predelay_samples.prepare(sr, 100.0);
        for s in [
            &mut self.damping,
            &mut self.width,
            &mut self.wet,
            &mut self.dry,
        ] {
            s.prepare(sr, SMOOTH_MS);
        }
        self.retune();
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        let to_samples = 0.001 * self.sample_rate;
        for block in interleaved.chunks_mut(32 * self.channels) {
            let moving = self.size.is_moving() || self.decay.is_moving();
            for frame in block.chunks_exact_mut(self.channels) {
                let left = frame[0];
                let right = if self.channels > 1 { frame[1] } else { left };
                let predelay = self.predelay_samples.next();
                let mut side = [0.0f32; 2];
                for (i, x) in [left, right].into_iter().enumerate() {
                    self.predelay[i].push(x);
                    let x = self.predelay[i].read_linear(predelay);
                    self.low_state[i] =
                        flush(self.low_state[i] + self.low_cut * (x - self.low_state[i]));
                    let mut x = x - self.low_state[i];
                    for ((line, len), g) in self.diffusers[i].iter_mut().zip(DIFFUSION) {
                        let delayed = line.read(*len - 1);
                        let v = flush(x + g * delayed);
                        line.push(v);
                        x = delayed - g * v;
                    }
                    side[i] = x;
                }

                let scale = self.size.next() * to_samples;
                self.decay.next();
                let damping = self.damping.next();
                let (c, s) = self.lfo;
                let (dc, ds) = self.lfo_step;
                self.lfo = (c * dc - s * ds, s * dc + c * ds);
                let wobble = [c, s, -c, -s, s, c, -s, -c];
                let mut out = [0.0f32; LINES];
                for i in 0..LINES {
                    let delay = LINE_MS[i] * scale + (1.0 + wobble[i]) * WOBBLE_MS * to_samples;
                    let x = self.lines[i].read_cubic(delay);
                    self.damp_state[i] = flush(x + (self.damp_state[i] - x) * damping);
                    out[i] = self.damp_state[i] * self.gains[i];
                }
                let reflect = out.iter().sum::<f32>() * (2.0 / LINES as f32);
                for i in 0..LINES {
                    self.lines[i].push(flush(side[i % 2] - (out[i] - reflect)));
                }

                let l = (out[0] - out[2] + out[4] - out[6]) * 0.5;
                let r = (out[1] - out[3] + out[5] - out[7]) * 0.5;
                let (mid, half) = (0.5 * (l + r), 0.5 * (l - r) * self.width.next());
                let wet = self.wet.next();
                let dry = self.dry.next();
                let reverb = [(mid + half) * wet, (mid - half) * wet];
                if self.channels == 1 {
                    frame[0] = left * dry + mid * std::f32::consts::SQRT_2 * wet;
                } else {
                    for (ch, x) in frame.iter_mut().enumerate() {
                        *x = *x * dry + reverb[ch % 2];
                    }
                }
            }
            if moving {
                self.update_gains();
            }
        }
        // Rounding errors would slowly change the oscillator's amplitude.
        let norm = self.lfo.0.hypot(self.lfo.1).recip();
        self.lfo = (self.lfo.0 * norm, self.lfo.1 * norm);
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.predelay.iter_mut().for_each(DelayLine::clear);
        for (line, _) in self.diffusers.iter_mut().flatten() {
            line.clear();
        }
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.damp_state = [0.0; LINES];
        self.low_state = [0.0; 2];
        self.lfo = (1.0, 0.0);
        for s in [
            &mut self.predelay_samples,
            &mut self.size,
            &mut self.decay,
            &mut self.damping,
            &mut self.width,
            &mut self.wet,
            &mut self.dry,
        ] {
            s.finish();
        }
        self.update_gains();
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Reverb).clone();
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, rms, run};

    fn tail(p: ReverbParams, seconds: usize) -> Vec<f32> {
        let mut fx = Reverb::new(ReverbParams {
            wet: 100.0,
            dry: 0.0,
            ..p
        });
        fx.prepare(48_000, 2, 480);
        let mut noise = crate::util::osc::Noise::new(5);
        let mut s = vec![0.0; 96_000 * seconds];
        s[..4800].fill_with(|| noise.next());
        run(&mut fx, &mut s, 2);
        s
    }

    #[test]
    fn tail_decays_at_the_requested_rate() {
        for (decay_s, size) in [(0.5, 30.0), (2.0, 60.0), (6.0, 100.0)] {
            let s = tail(
                ReverbParams {
                    decay_s,
                    size,
                    damping: 0.0,
                    low_cut_hz: 20.0,
                    ..Default::default()
                },
                4,
            );
            let window = 9600;
            let at = |t: f32| {
                let i = (t * 48_000.0) as usize * 2;
                20.0 * rms(&s[i..i + window]).log10()
            };
            let (a, b) = (0.25, 0.25 + decay_s.min(3.0) * 0.6);
            let rt60 = 60.0 * (b - a) / (at(a) - at(b));
            assert!(
                (rt60 / decay_s - 1.0).abs() < 0.15,
                "wanted {decay_s}, got {rt60}"
            );
        }
    }

    #[test]
    fn tail_reaches_silence_and_is_stereo() {
        let s = tail(
            ReverbParams {
                decay_s: 0.3,
                ..Default::default()
            },
            4,
        );
        assert!(s[s.len() - 9600..].iter().all(|x| x.abs() < 1e-9));
        let (l, r) = (channel(&s, 2, 0), channel(&s, 2, 1));
        let diff: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        assert!(rms(&diff) > 0.5 * rms(&l));
        let mono = tail(
            ReverbParams {
                width: 0.0,
                ..Default::default()
            },
            1,
        );
        assert!(mono.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]));
    }

    #[test]
    fn damping_darkens_the_tail() {
        let treble = |damping| {
            let s = channel(
                &tail(
                    ReverbParams {
                        damping,
                        ..Default::default()
                    },
                    2,
                ),
                2,
                0,
            );
            let part = &s[24_000..];
            crate::test_util::band_energy(part, 48_000, 6000.0, 16_000.0)
                / crate::test_util::band_energy(part, 48_000, 200.0, 2000.0)
        };
        assert!(treble(80.0) < treble(0.0) * 0.05);
    }
}
