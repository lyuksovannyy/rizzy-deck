//! Echo.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::biquad::{Biquad, Coeffs, Shape};
use crate::util::delay::DelayLine;
use crate::util::flush;
use crate::util::smooth::{SMOOTH_MS, Smoothed};

/// Longest delay time.
const MAX_MS: f32 = 3000.0;

params! {
    /// Settings of [`Delay`].
    DelayParams {
        /// Time between echoes.
        time_ms: num(350.0, 1.0, 3000.0, "ms", Log) "Time";
        /// Volume of each echo compared to the one before.
        feedback: num(35.0, 0.0, 98.0, "%", Linear) "Feedback";
        /// Echoes lose what is below this frequency.
        low_cut_hz: num(120.0, 20.0, 2000.0, "Hz", Log) "Low Cut";
        /// Echoes lose what is above this frequency.
        high_cut_hz: num(6000.0, 200.0, 20000.0, "Hz", Log) "High Cut";
        /// Echoes jump between left and right.
        ping_pong: flag(false) "Ping-pong";
        /// Volume of the echoes.
        wet: num(30.0, 0.0, 100.0, "%", Linear) "Wet";
        /// Volume of the dry signal.
        dry: num(100.0, 0.0, 100.0, "%", Linear) "Dry";
    }
}

/// Echo with filtered feedback. Changing the time bends the pitch of the echoes like a tape delay.
#[derive(Debug)]
pub struct Delay {
    p: DelayParams,
    sample_rate: f32,
    channels: usize,
    lines: Vec<DelayLine>,
    low_cut: Biquad,
    high_cut: Biquad,
    time: Smoothed,
    feedback: Smoothed,
    /// 0 is normal, 1 is ping-pong.
    cross: Smoothed,
    wet: Smoothed,
    dry: Smoothed,
    echoes: Vec<f32>,
}

impl Delay {
    /// Creates the effect.
    pub fn new(p: DelayParams) -> Self {
        Self {
            sample_rate: 0.0,
            channels: 0,
            lines: Vec::new(),
            low_cut: Biquad::new(),
            high_cut: Biquad::new(),
            time: Smoothed::new(1.0),
            feedback: Smoothed::new(p.feedback / 100.0),
            cross: Smoothed::new(f32::from(u8::from(p.ping_pong))),
            wet: Smoothed::new(p.wet / 100.0),
            dry: Smoothed::new(p.dry / 100.0),
            echoes: Vec::new(),
            p,
        }
    }

    fn retune(&mut self) {
        let sr = f64::from(self.sample_rate);
        let q = std::f64::consts::FRAC_1_SQRT_2;
        self.low_cut.set(Coeffs::design(
            Shape::HighPass,
            sr,
            f64::from(self.p.low_cut_hz),
            q,
            0.0,
        ));
        self.high_cut.set(Coeffs::design(
            Shape::LowPass,
            sr,
            f64::from(self.p.high_cut_hz),
            q,
            0.0,
        ));
        self.time
            .set((self.p.time_ms * 0.001 * self.sample_rate - 1.0).max(1.0));
        self.feedback.set(self.p.feedback / 100.0);
        self.cross.set(f32::from(u8::from(self.p.ping_pong)));
        self.wet.set(self.p.wet / 100.0);
        self.dry.set(self.p.dry / 100.0);
    }

    fn smoothers(&mut self) -> [&mut Smoothed; 4] {
        [
            &mut self.feedback,
            &mut self.cross,
            &mut self.wet,
            &mut self.dry,
        ]
    }
}

impl Effect for Delay {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        let max = (MAX_MS * 0.001 * self.sample_rate) as usize + 4;
        self.lines = vec![DelayLine::new(max); channels];
        self.echoes = vec![0.0; channels];
        let sr = self.sample_rate;
        self.low_cut.prepare(sr, channels);
        self.high_cut.prepare(sr, channels);
        self.time.prepare(sr, 150.0);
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
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let time = self.time.next();
            let feedback = self.feedback.next();
            let cross = self.cross.next();
            let wet = self.wet.next();
            let dry = self.dry.next();
            self.low_cut.advance();
            self.high_cut.advance();
            for (ch, (echo, line)) in self.echoes.iter_mut().zip(&self.lines).enumerate() {
                let x = f64::from(line.read_cubic(time));
                let x = self.low_cut.tick(ch, x);
                *echo = self.high_cut.tick(ch, x) as f32;
            }
            if self.channels >= 2 {
                // Ping-pong: the mono input enters on the left and every echo changes sides.
                let (l, r) = (frame[0], frame[1]);
                let (el, er) = (self.echoes[0], self.echoes[1]);
                let straight = 1.0 - cross;
                let in_left = l * straight + 0.5 * (l + r) * cross;
                let in_right = r * straight;
                self.lines[0].push(flush(in_left + feedback * (el * straight + er * cross)));
                // The first echo on the right is one bounce later, so it is already quieter.
                self.lines[1].push(flush(in_right + feedback * (er * straight + el * cross)));
            }
            let first = if self.channels >= 2 { 2 } else { 0 };
            for ch in first..self.channels {
                self.lines[ch].push(flush(frame[ch] + feedback * self.echoes[ch]));
            }
            for (x, echo) in frame.iter_mut().zip(&self.echoes) {
                *x = *x * dry + echo * wet;
            }
        }
        self.low_cut.flush();
        self.high_cut.flush();
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.low_cut.reset();
        self.high_cut.reset();
        self.time.finish();
        self.smoothers().into_iter().for_each(Smoothed::finish);
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, Delay).clone();
        self.retune();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, peak, run};

    fn echoes(ping_pong: bool) -> (Vec<f32>, Vec<f32>) {
        let mut fx = Delay::new(DelayParams {
            time_ms: 100.0,
            feedback: 50.0,
            low_cut_hz: 20.0,
            high_cut_hz: 20_000.0,
            ping_pong,
            wet: 100.0,
            dry: 0.0,
        });
        fx.prepare(48_000, 2, 480);
        let mut s = vec![0.0; 96_000];
        // A smooth 2 ms bump, which the filters in the loop leave alone.
        for n in 0..96 {
            let x = (std::f32::consts::PI * n as f32 / 96.0).sin().powi(2);
            (s[2 * n], s[2 * n + 1]) = (x, x);
        }
        run(&mut fx, &mut s, 2);
        (channel(&s, 2, 0), channel(&s, 2, 1))
    }

    /// Peak around the n-th echo.
    fn at(s: &[f32], n: usize) -> f32 {
        peak(&s[n * 4800 - 5..n * 4800 + 150])
    }

    #[test]
    fn echoes_repeat_and_fade() {
        let (l, r) = echoes(false);
        assert_eq!(l, r);
        assert!(peak(&l[..4790]) == 0.0);
        assert!(at(&l, 1) > 0.8);
        for n in 1..5 {
            let ratio = at(&l, n + 1) / at(&l, n);
            assert!((0.4..0.52).contains(&ratio), "echo {n}: {ratio}");
        }
    }

    #[test]
    fn ping_pong_alternates() {
        let (l, r) = echoes(true);
        assert!(at(&l, 1) > 0.8 && at(&r, 1) < 1e-3);
        assert!(at(&r, 2) > 0.35 && at(&l, 2) < 1e-2);
        assert!(at(&l, 3) > 0.15 && at(&r, 3) < 1e-2);
    }

    #[test]
    fn full_feedback_stays_bounded() {
        let mut fx = Delay::new(DelayParams {
            time_ms: 5.0,
            feedback: 98.0,
            ..Default::default()
        });
        fx.prepare(48_000, 1, 480);
        let mut s = crate::test_util::sine(1000.0, 48_000, 480_000);
        run(&mut fx, &mut s, 1);
        assert!(peak(&s) < 40.0);
    }
}
