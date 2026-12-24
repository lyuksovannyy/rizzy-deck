//! A streaming windowed-sinc resampler whose rate can be adjusted while it runs.

use super::Stereo;
use std::sync::LazyLock;

/// Input samples used for one output sample.
const TAPS: usize = 32;
/// Input samples after the current position that must be known.
const AHEAD: usize = TAPS / 2;
const PHASES: usize = 256;

/// `PHASES + 1` kernels, each for another position between two samples, at a cutoff that suits the
/// ratio.
struct Kernels(Vec<[f32; TAPS]>);

impl Kernels {
    fn new(cutoff: f64) -> Self {
        // Kaiser window; this beta keeps aliases below -80 dB.
        const BETA: f64 = 8.0;
        let bessel = |x: f64| {
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..32 {
                term *= (x / (2.0 * f64::from(k))).powi(2);
                sum += term;
            }
            sum
        };
        let half = AHEAD as f64;
        let kernels = (0..=PHASES)
            .map(|phase| {
                let offset = phase as f64 / PHASES as f64;
                let mut kernel: [f64; TAPS] = std::array::from_fn(|tap| {
                    let x = tap as f64 - (half - 1.0) - offset;
                    let t = std::f64::consts::PI * x * cutoff;
                    let sinc = if t.abs() < 1e-9 { 1.0 } else { t.sin() / t };
                    let window = (1.0 - (x / half).powi(2)).max(0.0).sqrt();
                    sinc * bessel(BETA * window) / bessel(BETA)
                });
                // The same volume at every phase.
                let sum: f64 = kernel.iter().sum();
                kernel.iter_mut().for_each(|value| *value /= sum);
                kernel.map(|value| value as f32)
            })
            .collect();
        Self(kernels)
    }
}

/// Resamples stereo sound to 48 kHz.
pub(super) struct Resampler {
    kernels: &'static Kernels,
    /// Input samples per output sample.
    step: f64,
    /// Input not used up yet, beginning `AHEAD - 1` samples before the current position.
    input: Vec<Stereo>,
    /// The current position between two input samples.
    phase: f64,
}

impl Resampler {
    pub fn new(input_rate: u32) -> Self {
        static FULL: LazyLock<Kernels> = LazyLock::new(|| Kernels::new(1.0));
        // For 88.2 and 96 kHz.
        static HALF: LazyLock<Kernels> = LazyLock::new(|| Kernels::new(0.47));
        static QUARTER: LazyLock<Kernels> = LazyLock::new(|| Kernels::new(0.23));
        let step = f64::from(input_rate) / 48_000.0;
        let kernels = match step {
            ..=1.02 => &*FULL,
            ..=2.02 => &*HALF,
            _ => &*QUARTER,
        };
        Self {
            kernels,
            step,
            input: vec![[0.0; 2]; AHEAD - 1],
            phase: 0.0,
        }
    }

    /// How far the next sample to be pushed is ahead of the next one to come out, in samples of the
    /// output.
    pub fn pending(&self, speed: f64) -> f64 {
        ((self.input.len() - (AHEAD - 1)) as f64 - self.phase) / (self.step * speed)
    }

    /// Adds input and appends what can be computed from it. `speed` is close to 1; more makes the
    /// sound shorter.
    pub fn push(&mut self, input: &[Stereo], speed: f64, out: &mut Vec<Stereo>) {
        self.input.extend_from_slice(input);
        let step = self.step * speed;
        let mut at = 0usize;
        if step == 1.0 && self.phase == 0.0 {
            // The kernel would only pick this very sample.
            let ready = self.input.len().saturating_sub(TAPS - 1);
            out.extend_from_slice(&self.input[AHEAD - 1..][..ready]);
            at = ready;
        } else {
            while at + TAPS <= self.input.len() {
                out.push(self.sample(&self.input[at..at + TAPS]));
                self.phase += step;
                let whole = self.phase as usize;
                at += whole;
                self.phase -= whole as f64;
            }
        }
        // `at` may lie beyond the end when shrinking; the rest is skipped with the next input.
        let skip = at.min(self.input.len());
        self.input.drain(..skip);
        self.phase += (at - skip) as f64;
        while self.phase >= 1.0 && !self.input.is_empty() {
            self.input.remove(0);
            self.phase -= 1.0;
        }
    }

    /// Appends what is still inside, as if silence followed.
    pub fn flush(&mut self, out: &mut Vec<Stereo>) {
        self.push(&[[0.0; 2]; AHEAD], 1.0, out);
    }

    fn sample(&self, input: &[Stereo]) -> Stereo {
        let position = self.phase * PHASES as f64;
        let index = (position as usize).min(PHASES - 1);
        let between = (position - index as f64) as f32;
        let (a, b) = (&self.kernels.0[index], &self.kernels.0[index + 1]);
        let mut sum = [0.0f32; 2];
        for ((input, a), b) in input.iter().zip(a).zip(b) {
            let weight = a + (b - a) * between;
            sum[0] += input[0] * weight;
            sum[1] += input[1] * weight;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: f64, hertz: f64, len: usize) -> Vec<Stereo> {
        (0..len)
            .map(|i| {
                let value = (i as f64 / rate * hertz * std::f64::consts::TAU).sin() as f32;
                [value, -value]
            })
            .collect()
    }

    fn run(rate: u32, input: &[Stereo]) -> Vec<Stereo> {
        let mut resampler = Resampler::new(rate);
        let mut out = Vec::new();
        for chunk in input.chunks(441) {
            resampler.push(chunk, 1.0, &mut out);
        }
        resampler.flush(&mut out);
        out
    }

    #[test]
    fn same_rate_is_exact() {
        let input = sine(48_000.0, 997.0, 5000);
        assert_eq!(run(48_000, &input), input);
    }

    #[test]
    fn other_rates_keep_pitch_time_and_volume() {
        for rate in [8_000, 44_100, 96_000, 192_000] {
            let input = sine(f64::from(rate), 997.0, rate as usize / 2);
            let out = run(rate, &input);
            assert!(out.len().abs_diff(24_000) <= 2, "{rate}: {}", out.len());
            let ideal = sine(48_000.0, 997.0, 24_000);
            for (got, want) in out.iter().zip(&ideal).take(23_900).skip(100) {
                assert!((got[0] - want[0]).abs() < 0.002, "{rate}: {got:?} {want:?}");
                assert_eq!(got[0], -got[1]);
            }
        }
    }

    #[test]
    fn shrinking_does_not_alias() {
        let input = sine(96_000.0, 30_000.0, 9600);
        let out = run(96_000, &input);
        let peak = out[100..4700]
            .iter()
            .fold(0.0f32, |peak, s| peak.max(s[0].abs()));
        assert!(peak < 0.001, "{peak}");
    }
}
