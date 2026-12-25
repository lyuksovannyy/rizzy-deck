//! Streaming sample-rate conversion with a windowed-sinc filter.
//!
//! Used to run RNNoise, which only knows 48 kHz, at other rates, and to bring impulse responses to
//! the rate of the stream. Any pair of rates works: the position is kept as an exact fraction, so
//! the converter never drifts.

use std::f64::consts::PI;

/// Zero crossings of the sinc on each side of the center.
const HALF: usize = 16;
const PHASES: usize = 256;

/// Modified Bessel function of the first kind, order zero (for Kaiser windows).
pub fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > sum * 1e-12 {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

/// Converts one channel. Push input samples and take the outputs each one completes.
#[derive(Clone, Debug)]
pub struct Resampler {
    /// `PHASES + 1` rows of `width` taps.
    table: Vec<f32>,
    width: usize,
    history: Vec<f32>,
    pos: usize,
    /// Position of the next output after the newest input, in units of 1/out_rate input samples.
    frac: u32,
    in_rate: u32,
    out_rate: u32,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let (in_rate, out_rate) = (in_rate.max(1), out_rate.max(1));
        // When reducing the rate the filter must cut at the lower Nyquist frequency, which makes
        // it proportionally longer.
        let scale = (f64::from(out_rate) / f64::from(in_rate)).min(1.0);
        let half = (HALF as f64 / scale).ceil() as usize;
        let width = 2 * half;
        let cutoff = scale * 0.93;
        let beta = 8.0;
        let mut table = vec![0.0; (PHASES + 1) * width];
        for (phase, row) in table.chunks_exact_mut(width).enumerate() {
            let frac = phase as f64 / PHASES as f64;
            let mut taps = Vec::with_capacity(width);
            for i in 0..width {
                // Tap i weighs the sample that lies `half - 1 - i` before the read position.
                let x = (half as f64 - 1.0 - i as f64) + frac;
                let sinc = if x.abs() < 1e-12 {
                    cutoff
                } else {
                    (PI * cutoff * x).sin() / (PI * x)
                };
                let r = (x / half as f64).clamp(-1.0, 1.0);
                taps.push(sinc * bessel_i0(beta * (1.0 - r * r).sqrt()) / bessel_i0(beta));
            }
            let sum: f64 = taps.iter().sum();
            for (slot, t) in row.iter_mut().zip(&taps) {
                *slot = (t / sum) as f32;
            }
        }
        Self {
            table,
            width,
            history: vec![0.0; width * 2],
            pos: 0,
            frac: 0,
            in_rate,
            out_rate,
        }
    }

    /// Delay in input samples.
    pub fn delay(&self) -> usize {
        self.width / 2
    }

    /// Most outputs one input can complete.
    #[cfg(test)]
    pub fn max_outputs(&self) -> usize {
        (self.out_rate / self.in_rate) as usize + 1
    }

    /// Feeds one sample and calls `out` for every output sample it completes.
    #[inline]
    pub fn push(&mut self, x: f32, mut out: impl FnMut(f32)) {
        self.history[self.pos] = x;
        self.history[self.pos + self.width] = x;
        self.pos += 1;
        if self.pos == self.width {
            self.pos = 0;
        }
        let window = &self.history[self.pos..self.pos + self.width];
        while self.frac < self.out_rate {
            let position = f64::from(self.frac) / f64::from(self.out_rate) * PHASES as f64;
            let row = position as usize;
            let blend = (position - row as f64) as f32;
            let a = super::dot(window, &self.table[row * self.width..][..self.width]);
            let b = super::dot(window, &self.table[(row + 1) * self.width..][..self.width]);
            out(a + (b - a) * blend);
            self.frac += self.in_rate;
        }
        self.frac -= self.out_rate;
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.pos = 0;
        self.frac = 0;
    }
}

/// Converts a whole channel at once, without delay. Allocates; not for the audio thread.
pub fn resample_all(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
    if in_rate == out_rate {
        return input.to_vec();
    }
    let mut r = Resampler::new(in_rate, out_rate);
    let wanted = (input.len() as u64 * u64::from(out_rate)).div_ceil(u64::from(in_rate)) as usize;
    let mut out = Vec::with_capacity(wanted + 8);
    // Feed the filter's delay first without keeping its output, then start at the exact origin.
    let delay = r.delay();
    for x in input
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0.0, delay))
        .take(delay)
    {
        r.push(x, |_| {});
    }
    r.frac = 0;
    for x in input
        .iter()
        .copied()
        .chain(std::iter::repeat_n(0.0, delay + 2))
        .skip(delay)
    {
        r.push(x, |y| out.push(y));
    }
    out.truncate(wanted);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_survives_common_rate_pairs() {
        for (a, b) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (16_000, 48_000),
            (48_000, 16_000),
            (96_000, 48_000),
            (44_056, 48_000),
        ] {
            let w = std::f64::consts::TAU * 1000.0;
            let input: Vec<f32> = (0..a)
                .map(|n| (w * f64::from(n) / f64::from(a)).sin() as f32)
                .collect();
            let out = resample_all(&input, a, b);
            assert_eq!(out.len(), b as usize);
            let worst = (1000..b as usize - 1000)
                .map(|n| (f64::from(out[n]) - (w * n as f64 / f64::from(b)).sin()).abs())
                .fold(0.0, f64::max);
            assert!(worst < 2e-3, "{a} -> {b}: {worst}");
        }
    }

    #[test]
    fn frequencies_above_the_new_nyquist_are_removed() {
        let input = crate::test_util::sine(11_000.0, 48_000, 48_000);
        let out = resample_all(&input, 48_000, 16_000);
        let peak = out[500..15_000].iter().fold(0.0f32, |p, x| p.max(x.abs()));
        assert!(peak < 0.001, "{peak}");
    }

    #[test]
    fn output_count_is_exact() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut count = 0;
        for _ in 0..441_000 {
            let before = count;
            r.push(0.0, |_| count += 1);
            assert!(count - before <= r.max_outputs());
        }
        assert_eq!(count, 480_000);
    }
}
