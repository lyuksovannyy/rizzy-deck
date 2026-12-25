//! Second-order filters: the RBJ audio EQ cookbook designs, with changes that glide.
//!
//! A change crossfades from the old filter to the new one, which starts with the recent past of the
//! old one. Interpolating the coefficients instead would pass through filters that resemble neither
//! end and can resonate: a crossover that jumps from 200 to 5000 Hz would thump.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

/// The response a [`Coeffs`] is designed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// 12 dB/octave low-pass.
    LowPass,
    /// 12 dB/octave high-pass.
    HighPass,
    /// 6 dB/octave low-pass; `q` and gain are ignored.
    LowPass1,
    /// 6 dB/octave high-pass; `q` and gain are ignored.
    HighPass1,
    /// Band-pass with 0 dB at its center.
    BandPass,
    /// Notch.
    Notch,
    /// All-pass (flat magnitude, 360 degrees of phase).
    AllPass,
    /// Bell of `gain_db` at its center.
    Peaking,
    /// Shelf of `gain_db` below the frequency.
    LowShelf,
    /// Shelf of `gain_db` above the frequency.
    HighShelf,
}

/// Normalized biquad coefficients (a0 = 1).
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coeffs {
    /// Passes the signal unchanged.
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Designs a filter. The frequency is kept between 1 Hz and 49% of the sample rate.
    pub fn design(shape: Shape, sample_rate: f64, freq: f64, q: f64, gain_db: f64) -> Self {
        let freq = freq.clamp(1.0, sample_rate * 0.49);
        let q = q.max(0.01);
        if matches!(shape, Shape::LowPass1 | Shape::HighPass1) {
            let k = (PI * freq / sample_rate).tan();
            let a1 = (k - 1.0) / (k + 1.0);
            let (b0, b1) = if shape == Shape::LowPass1 {
                (k / (k + 1.0), k / (k + 1.0))
            } else {
                (1.0 / (k + 1.0), -1.0 / (k + 1.0))
            };
            return Self {
                b0,
                b1,
                b2: 0.0,
                a1,
                a2: 0.0,
            };
        }
        let (sin, cos) = (TAU * freq / sample_rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let a = 10f64.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::LowPass | Shape::LowPass1 => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            Shape::HighPass | Shape::HighPass1 => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            Shape::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Shape::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Shape::AllPass => (
                1.0 - alpha,
                -2.0 * cos,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            Shape::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            Shape::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - s),
                    (a + 1.0) + (a - 1.0) * cos + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - s,
                )
            }
            Shape::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - s),
                    (a + 1.0) - (a - 1.0) * cos + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - s,
                )
            }
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Magnitude of the response at `freq`, as a linear factor. Useful for drawing EQ curves.
    pub fn magnitude(&self, sample_rate: f64, freq: f64) -> f64 {
        let w = TAU * freq / sample_rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let num = (self.b0 + self.b1 * c1 + self.b2 * c2).hypot(self.b1 * s1 + self.b2 * s2);
        let den = (1.0 + self.a1 * c1 + self.a2 * c2).hypot(self.a1 * s1 + self.a2 * s2);
        num / den
    }
}

/// Q of section `index` in a Butterworth cascade of `sections` biquads.
pub fn butterworth_q(sections: usize, index: usize) -> f64 {
    let order = (2 * sections) as f64;
    1.0 / (2.0 * (PI * (2 * index + 1) as f64 / (2.0 * order)).cos())
}

/// Memory of one biquad for one channel (transposed direct form II).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct State {
    z1: f64,
    z2: f64,
}

impl State {
    #[inline]
    pub fn tick(&mut self, c: &Coeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    #[inline]
    pub fn flush(&mut self) {
        if self.z1.abs() < 1e-20 && self.z2.abs() < 1e-20 {
            *self = Self::default();
        }
    }
}

/// Filter memory of one channel of a [`Biquad`].
#[derive(Clone, Copy, Debug, Default)]
struct Channel {
    state: State,
    /// Memory of the filter that is being faded in.
    next: State,
    /// The last two inputs, newest first.
    x: [f64; 2],
    /// The last two outputs, newest first.
    y: [f64; 2],
}

impl Channel {
    #[inline]
    fn remember(&mut self, x: f64, y: f64) {
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
    }

    /// The memory a filter would have if it had made the recent outputs itself.
    fn adopt(&self, c: &Coeffs) -> State {
        let ([x1, x2], [y1, y2]) = (self.x, self.y);
        State {
            z1: c.b1 * x1 - c.a1 * y1 + c.b2 * x2 - c.a2 * y2,
            z2: c.b2 * x1 - c.a2 * y1,
        }
    }
}

/// One biquad over several channels that glides to new settings.
#[derive(Clone, Debug)]
pub(crate) struct Biquad {
    current: Coeffs,
    /// The filter being faded in, while `remaining` is above zero.
    target: Coeffs,
    /// Settings that arrived during a fade; they get the next one.
    queued: Option<Coeffs>,
    remaining: u32,
    ramp: u32,
    /// Share of the new filter.
    mix: f64,
    channels: Vec<Channel>,
}

impl Biquad {
    pub fn new() -> Self {
        Self {
            current: Coeffs::IDENTITY,
            target: Coeffs::IDENTITY,
            queued: None,
            remaining: 0,
            ramp: 1,
            mix: 0.0,
            channels: Vec::new(),
        }
    }

    pub fn prepare(&mut self, sample_rate: f32, channels: usize) {
        self.ramp = ((sample_rate * 0.001 * super::smooth::SMOOTH_MS) as u32).max(1);
        self.channels = vec![Channel::default(); channels];
        self.finish();
    }

    /// Glides to new coefficients.
    pub fn set(&mut self, target: Coeffs) {
        if target == self.queued.unwrap_or(self.target) {
            return;
        }
        if self.remaining > 0 {
            self.queued = Some(target);
        } else {
            self.begin(target);
        }
    }

    fn begin(&mut self, target: Coeffs) {
        self.target = target;
        self.remaining = self.ramp;
        self.mix = 0.0;
        for ch in &mut self.channels {
            ch.next = ch.adopt(&target);
        }
    }

    pub fn finish(&mut self) {
        self.target = self.queued.take().unwrap_or(self.target);
        self.current = self.target;
        self.remaining = 0;
    }

    /// Moves the fade one sample; call once per frame before `tick`.
    #[inline]
    pub fn advance(&mut self) {
        if self.remaining > 0 {
            self.step();
        }
    }

    fn step(&mut self) {
        self.remaining -= 1;
        self.mix = 1.0 - f64::from(self.remaining) / f64::from(self.ramp);
        if self.remaining == 0 {
            self.current = self.target;
            for ch in &mut self.channels {
                ch.state = ch.next;
            }
            if let Some(target) = self.queued.take() {
                self.begin(target);
            }
        }
    }

    #[inline]
    pub fn tick(&mut self, channel: usize, x: f64) -> f64 {
        let ch = &mut self.channels[channel];
        let mut y = ch.state.tick(&self.current, x);
        if self.remaining > 0 {
            y += (ch.next.tick(&self.target, x) - y) * self.mix;
        }
        ch.remember(x, y);
        y
    }

    /// Whether this section currently does nothing, so it can be skipped.
    pub fn is_identity(&self) -> bool {
        self.remaining == 0 && self.current == Coeffs::IDENTITY
    }

    pub fn process(&mut self, interleaved: &mut [f32]) {
        let channels = self.channels.len();
        if channels == 0 {
            return;
        }
        if self.is_identity() {
            // Only the recent past matters, for the next change.
            let tail = interleaved.len().saturating_sub(2 * channels);
            for frame in interleaved[tail..].chunks_exact(channels) {
                for (ch, x) in self.channels.iter_mut().zip(frame) {
                    ch.remember(f64::from(*x), f64::from(*x));
                }
            }
            return;
        }
        let mut steady = interleaved;
        while self.remaining > 0 && steady.len() >= channels {
            let (frame, rest) = steady.split_at_mut(channels);
            self.advance();
            for (channel, x) in frame.iter_mut().enumerate() {
                *x = self.tick(channel, f64::from(*x)) as f32;
            }
            steady = rest;
        }
        let c = self.current;
        for (channel, ch) in self.channels.iter_mut().enumerate() {
            let mut s = *ch;
            for x in steady.iter_mut().skip(channel).step_by(channels) {
                let input = f64::from(*x);
                let y = s.state.tick(&c, input);
                s.remember(input, y);
                *x = y as f32;
            }
            *ch = s;
        }
        self.flush();
    }

    pub fn flush(&mut self) {
        for ch in &mut self.channels {
            ch.state.flush();
            ch.next.flush();
        }
    }

    pub fn reset(&mut self) {
        self.channels.fill(Channel::default());
        self.finish();
    }
}

/// A 4th-order Linkwitz-Riley crossover: `low + high` has a flat magnitude.
#[derive(Clone, Debug)]
pub(crate) struct Crossover {
    low: [Biquad; 2],
    high: [Biquad; 2],
}

impl Crossover {
    pub fn new() -> Self {
        Self {
            low: [Biquad::new(), Biquad::new()],
            high: [Biquad::new(), Biquad::new()],
        }
    }

    pub fn prepare(&mut self, sample_rate: f32, channels: usize) {
        for f in self.low.iter_mut().chain(&mut self.high) {
            f.prepare(sample_rate, channels);
        }
    }

    pub fn set(&mut self, sample_rate: f32, freq: f32) {
        let (sr, f) = (f64::from(sample_rate), f64::from(freq));
        let low = Coeffs::design(Shape::LowPass, sr, f, FRAC_1_SQRT_2, 0.0);
        let high = Coeffs::design(Shape::HighPass, sr, f, FRAC_1_SQRT_2, 0.0);
        self.low.iter_mut().for_each(|s| s.set(low));
        self.high.iter_mut().for_each(|s| s.set(high));
    }

    #[inline]
    pub fn advance(&mut self) {
        for f in self.low.iter_mut().chain(&mut self.high) {
            f.advance();
        }
    }

    /// Splits one sample into its low and high part.
    #[inline]
    pub fn split(&mut self, channel: usize, x: f64) -> (f64, f64) {
        let low = self.low[0].tick(channel, x);
        let high = self.high[0].tick(channel, x);
        (
            self.low[1].tick(channel, low),
            self.high[1].tick(channel, high),
        )
    }

    pub fn flush(&mut self) {
        for f in self.low.iter_mut().chain(&mut self.high) {
            f.flush();
        }
    }

    pub fn reset(&mut self) {
        for f in self.low.iter_mut().chain(&mut self.high) {
            f.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Measures the magnitude of a filter from its impulse response.
    fn measured(c: Coeffs, sr: f64, freq: f64) -> f64 {
        let mut state = State::default();
        let (mut re, mut im) = (0.0, 0.0);
        for n in 0..200_000 {
            let y = state.tick(&c, if n == 0 { 1.0 } else { 0.0 });
            let (s, co) = (TAU * freq / sr * f64::from(n)).sin_cos();
            re += y * co;
            im -= y * s;
        }
        re.hypot(im)
    }

    #[test]
    fn impulse_response_matches_the_analytic_magnitude() {
        for shape in [
            Shape::LowPass,
            Shape::HighPass,
            Shape::LowPass1,
            Shape::HighPass1,
            Shape::BandPass,
            Shape::Notch,
            Shape::AllPass,
            Shape::Peaking,
            Shape::LowShelf,
            Shape::HighShelf,
        ] {
            for (f0, q, gain) in [(80.0, 0.7, 6.0), (1000.0, 2.0, -9.0), (12_000.0, 1.0, 12.0)] {
                let c = Coeffs::design(shape, 48_000.0, f0, q, gain);
                for f in [30.0, 80.0, 500.0, 1000.0, 5000.0, 12_000.0, 20_000.0] {
                    let (m, a) = (measured(c, 48_000.0, f), c.magnitude(48_000.0, f));
                    assert!((m - a).abs() < 1e-6, "{shape:?} {f0} at {f}: {m} vs {a}");
                }
            }
        }
    }

    #[test]
    fn designs_hit_their_analog_reference_points() {
        let db = |c: Coeffs, f| 20.0 * c.magnitude(48_000.0, f).log10();
        let d = |s, f, q, g| Coeffs::design(s, 48_000.0, f, q, g);
        assert!((db(d(Shape::LowPass, 1000.0, FRAC_1_SQRT_2, 0.0), 1000.0) + 3.0103).abs() < 1e-3);
        assert!((db(d(Shape::HighPass, 1000.0, 2.0, 0.0), 1000.0) - 6.0206).abs() < 1e-3);
        assert!((db(d(Shape::LowPass1, 1000.0, 1.0, 0.0), 1000.0) + 3.0103).abs() < 1e-3);
        assert!((db(d(Shape::Peaking, 1000.0, 3.0, 7.5), 1000.0) - 7.5).abs() < 1e-6);
        assert!((db(d(Shape::LowShelf, 1000.0, 0.7, -5.0), 0.01) + 5.0).abs() < 1e-3);
        assert!((db(d(Shape::LowShelf, 1000.0, 0.7, -5.0), 1000.0) + 2.5).abs() < 1e-3);
        assert!((db(d(Shape::HighShelf, 1000.0, 0.7, 5.0), 24_000.0) - 5.0).abs() < 1e-3);
        assert!(db(d(Shape::Notch, 1000.0, 1.0, 0.0), 1000.0) < -200.0);
        assert!(db(d(Shape::BandPass, 1000.0, 4.0, 0.0), 1000.0).abs() < 1e-6);
    }

    #[test]
    fn crossover_halves_sum_flat() {
        let mut x = Crossover::new();
        x.prepare(48_000.0, 1);
        x.set(48_000.0, 2000.0);
        x.reset();
        let impulse: Vec<f64> = (0..20_000)
            .map(|n| {
                let (l, h) = x.split(0, if n == 0 { 1.0 } else { 0.0 });
                l + h
            })
            .collect();
        for f in [50.0, 1000.0, 2000.0, 3000.0, 15_000.0] {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, y) in impulse.iter().enumerate() {
                let (s, c) = (TAU * f / 48_000.0 * n as f64).sin_cos();
                re += y * c;
                im -= y * s;
            }
            assert!((20.0 * re.hypot(im).log10()).abs() < 0.01);
        }
    }

    /// The new filter takes over the past of the old one, so a small change is seamless.
    #[test]
    fn small_changes_leave_no_trace() {
        let design = |freq| Coeffs::design(Shape::Peaking, 48_000.0, freq, 4.0, 12.0);
        let run = |changes: bool| {
            let mut f = Biquad::new();
            f.prepare(48_000.0, 1);
            f.set(design(100.0));
            f.finish();
            let mut s: Vec<f32> = (0..24_000)
                .map(|n| (TAU * 100.0 / 48_000.0 * f64::from(n)).sin() as f32)
                .collect();
            for (i, block) in s.chunks_mut(480).enumerate() {
                if changes && i >= 20 {
                    f.set(design(100.0 + 0.01 * (i % 2) as f64));
                }
                f.process(block);
            }
            s
        };
        let (still, moving) = (run(false), run(true));
        assert!(still.iter().zip(&moving).all(|(a, b)| (a - b).abs() < 0.01));
    }

    #[test]
    fn jumping_between_extreme_settings_stays_bounded() {
        let mut f = Biquad::new();
        f.prepare(48_000.0, 1);
        let mut peak = 0.0f32;
        for i in 0..400 {
            let freq = if i % 2 == 0 { 40.0 } else { 15_000.0 };
            f.set(Coeffs::design(Shape::LowPass, 48_000.0, freq, 0.707, 0.0));
            let mut block: Vec<f32> = (0..480).map(|n| (n as f32 * 0.05).sin()).collect();
            f.process(&mut block);
            peak = block.iter().fold(peak, |p, x| p.max(x.abs()));
        }
        assert!(peak < 3.0, "{peak}");
    }
}
