//! Four-times oversampling: for waveshapers (less aliasing) and for true-peak detection.

use super::dot;
use std::f64::consts::PI;

pub const FACTOR: usize = 4;
/// Taps per polyphase branch for waveshapers and loudness meters.
const TAPS: usize = 16;
/// Filter cutoff in cycles per oversampled step, just under the base rate's Nyquist frequency.
const CUTOFF: f64 = 0.5 / FACTOR as f64 * 0.92;

/// Kaiser-windowed sinc, `len` taps, cutoff in cycles per sample, unity gain at DC.
fn kaiser_sinc(len: usize, cutoff: f64, beta: f64) -> Vec<f64> {
    let mid = (len - 1) as f64 / 2.0;
    let mut taps: Vec<f64> = (0..len)
        .map(|n| {
            let x = n as f64 - mid;
            let sinc = if x == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * x).sin() / (PI * x)
            };
            let r = x / mid;
            sinc * super::resample::bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt())
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps
}

/// Interpolates one channel to four times its rate, with `TAPS` taps per output phase.
#[derive(Clone, Debug)]
pub struct Upsampler<const TAPS: usize = 16> {
    /// `branches[p]` holds the taps of output phase `p`, newest sample last.
    branches: [[f32; TAPS]; FACTOR],
    history: [[f32; TAPS]; 2],
    pos: usize,
}

impl Upsampler {
    pub fn new() -> Self {
        Self::design(CUTOFF, 6.0)
    }
}

impl<const TAPS: usize> Upsampler<TAPS> {
    fn design(cutoff: f64, beta: f64) -> Self {
        // One tap less than would fit: an odd number, so the delay is a whole number of
        // oversampled steps.
        let taps = kaiser_sinc(FACTOR * TAPS - 1, cutoff, beta);
        let mut branches = [[0.0; TAPS]; FACTOR];
        for (i, t) in taps.iter().enumerate() {
            branches[i % FACTOR][TAPS - 1 - i / FACTOR] = (*t * FACTOR as f64) as f32;
        }
        Self {
            branches,
            history: [[0.0; TAPS]; 2],
            pos: 0,
        }
    }

    /// Delay of the interpolated signal in oversampled steps.
    pub const DELAY: usize = (FACTOR * TAPS - 2) / 2;

    #[inline]
    pub fn push(&mut self, x: f32) -> [f32; FACTOR] {
        // The history is stored twice, so the last TAPS samples are always contiguous.
        self.history[0][self.pos] = x;
        self.history[1][self.pos] = x;
        self.pos = (self.pos + 1) % TAPS;
        let window = &self.history.as_flattened()[self.pos..self.pos + TAPS];
        std::array::from_fn(|p| dot(window, &self.branches[p]))
    }

    pub fn reset(&mut self) {
        self.history = [[0.0; TAPS]; 2];
    }
}

/// Taps per output phase of a [`PeakFinder`].
const PEAK_TAPS: usize = 64;

/// Finds the peaks between the samples of one channel, more exactly than [`Upsampler::new`]: its
/// long filter cuts off right at the Nyquist frequency, and a parabola through each highest point
/// finds the crest between two interpolated steps.
#[derive(Clone, Debug)]
pub struct PeakFinder {
    up: Upsampler<PEAK_TAPS>,
    /// The last two interpolated values, newest last.
    last: [f32; 2],
}

impl PeakFinder {
    /// Samples by which the result lags behind the input.
    pub const DELAY: usize = Upsampler::<PEAK_TAPS>::DELAY.div_ceil(FACTOR);

    pub fn new() -> Self {
        Self {
            up: Upsampler::design(0.5 / FACTOR as f64, 3.0),
            last: [0.0; 2],
        }
    }

    /// Highest level between the samples `DELAY` and `DELAY - 1` pushes ago.
    #[inline]
    pub fn push(&mut self, x: f32) -> f32 {
        let mut top = 0.0f32;
        for c in self.up.push(x) {
            let [a, b] = self.last;
            top = top.max(c.abs());
            if b.abs() >= a.abs() && b.abs() >= c.abs() {
                let bend = a - 2.0 * b + c;
                if bend != 0.0 {
                    let slope = a - c;
                    top = top.max((b - slope * slope / (8.0 * bend)).abs());
                }
            }
            self.last = [b, c];
        }
        top
    }

    pub fn reset(&mut self) {
        self.up.reset();
        self.last = [0.0; 2];
    }
}

/// Runs a waveshaper at four times the sample rate, for one channel.
#[derive(Clone, Debug)]
pub struct Oversampler {
    up: Upsampler,
    taps: [f32; FACTOR * TAPS],
    history: [f32; FACTOR * TAPS * 2],
    pos: usize,
}

impl Oversampler {
    /// Delay at the base rate. The interpolator delays by 31 oversampled steps and the decimator by
    /// 32; reading the last of each four steps turns those 63 into 60, which is 15 samples.
    pub const LATENCY: usize = (<Upsampler>::DELAY + 32 - 3) / FACTOR;

    pub fn new() -> Self {
        let mut taps = [0.0; FACTOR * TAPS];
        let design = kaiser_sinc(FACTOR * TAPS - 1, CUTOFF, 6.0);
        for (slot, t) in taps.iter_mut().zip(&design) {
            *slot = *t as f32;
        }
        Self {
            up: Upsampler::new(),
            taps,
            history: [0.0; FACTOR * TAPS * 2],
            pos: 0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32, mut shape: impl FnMut(f32) -> f32) -> f32 {
        const LEN: usize = FACTOR * TAPS;
        for v in self.up.push(x) {
            let y = shape(v);
            self.history[self.pos] = y;
            self.history[self.pos + LEN] = y;
            self.pos = (self.pos + 1) % LEN;
        }
        dot(&self.history[self.pos..self.pos + LEN], &self.taps)
    }

    pub fn reset(&mut self) {
        self.up.reset();
        self.history = [0.0; FACTOR * TAPS * 2];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linear_shaper_only_delays() {
        let mut o = Oversampler::new();
        let input: Vec<f32> = (0..2000)
            .map(|n| (n as f32 * 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).sin())
            .collect();
        for (n, x) in input.iter().enumerate() {
            let y = o.process(*x, |v| v);
            if n > 200 {
                assert!((y - input[n - Oversampler::LATENCY]).abs() < 2e-3, "{n}");
            }
        }
    }

    #[test]
    fn finds_the_peak_between_samples() {
        // A quarter-rate sine sampled 45 degrees off its crests never shows its real peak.
        let mut up = Upsampler::new();
        let mut peak = 0.0f32;
        for n in 0..400 {
            let x = (std::f32::consts::FRAC_PI_2 * n as f32 + std::f32::consts::FRAC_PI_4).sin();
            assert!(x.abs() < 0.708);
            for y in up.push(x) {
                if n > 40 {
                    peak = peak.max(y.abs());
                }
            }
        }
        assert!((peak - 1.0).abs() < 0.02, "{peak}");
    }

    #[test]
    fn the_peak_finder_is_exact_up_to_the_top() {
        for freq in [0.01, 0.1, 0.23, 0.3, 0.41, 0.46] {
            let mut finder = PeakFinder::new();
            let mut peak = 0.0f32;
            for n in 0..4000 {
                let y = finder.push((std::f32::consts::TAU * freq * n as f32 + 0.3).sin());
                // The first samples are the edge of a signal that starts.
                if n > 200 {
                    peak = peak.max(y);
                }
            }
            assert!((peak - 1.0).abs() < 0.015, "{freq}: {peak}");
        }
    }
}
