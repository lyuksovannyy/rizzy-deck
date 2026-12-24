//! Gain and stereo tools.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::Effect;
use crate::util::db_to_gain;
use crate::util::smooth::{SMOOTH_MS, Smoothed};

params! {
    /// Settings of [`Gain`].
    GainParams {
        /// Volume change. The lowest value is silence.
        gain_db: num(0.0, -80.0, 36.0, "dB", Linear) "Gain";
    }
}

/// Changes the volume without zipper noise.
#[derive(Debug)]
pub struct Gain {
    gain: Smoothed,
    channels: usize,
}

fn gain_factor(db: f32) -> f32 {
    if db <= -80.0 { 0.0 } else { db_to_gain(db) }
}

impl Gain {
    /// Creates the effect.
    pub fn new(params: GainParams) -> Self {
        Self {
            gain: Smoothed::new(gain_factor(params.gain_db)),
            channels: 0,
        }
    }
}

impl Effect for Gain {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.channels = channels;
        self.gain.prepare(sample_rate as f32, SMOOTH_MS);
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        if self.channels == 0 {
            return;
        }
        if !self.gain.is_moving() {
            let g = self.gain.value();
            interleaved.iter_mut().for_each(|x| *x *= g);
            return;
        }
        for frame in interleaved.chunks_exact_mut(self.channels) {
            let g = self.gain.next();
            frame.iter_mut().for_each(|x| *x *= g);
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        self.gain.finish();
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, Gain);
        self.gain.set(gain_factor(p.gain_db));
    }
}

params! {
    /// Settings of [`StereoTools`].
    StereoToolsParams {
        /// Stereo width: 0 is mono, 100 leaves the image unchanged, 200 doubles the side signal.
        width: num(100.0, 0.0, 200.0, "%", Linear) "Width";
        /// Balance: -100 is left only, 100 is right only.
        balance: num(0.0, -100.0, 100.0, "%", Linear) "Balance";
        /// Plays the average of both channels on both sides.
        mono: flag(false) "Mono";
        /// Exchanges left and right.
        swap: flag(false) "Swap Channels";
        /// Flips the polarity of the left input channel (the only channel of a mono stream).
        invert_left: flag(false) "Invert Left";
        /// Flips the polarity of the right input channel.
        invert_right: flag(false) "Invert Right";
    }
}

/// Width, balance, mono, swap and phase invert on the first two channels.
///
/// Everything is one 2x2 matrix whose entries glide, so each switch is free of clicks. On a mono
/// stream only the polarity switch has an effect; channels past the second pass unchanged.
#[derive(Debug)]
pub struct StereoTools {
    /// Left-from-left, left-from-right, right-from-left, right-from-right.
    matrix: [Smoothed; 4],
    mono_gain: Smoothed,
    channels: usize,
}

fn stereo_matrix(p: &StereoToolsParams) -> [f32; 4] {
    let width = if p.mono { 0.0 } else { p.width / 100.0 };
    let (near, far) = (0.5 * (1.0 + width), 0.5 * (1.0 - width));
    let mut m = [near, far, far, near];
    if p.swap {
        m = [m[2], m[3], m[0], m[1]];
    }
    let balance = p.balance / 100.0;
    let (left, right) = ((1.0 - balance).min(1.0), (1.0 + balance).min(1.0));
    let (il, ir) = (sign(p.invert_left), sign(p.invert_right));
    [
        m[0] * left * il,
        m[1] * left * ir,
        m[2] * right * il,
        m[3] * right * ir,
    ]
}

fn sign(invert: bool) -> f32 {
    if invert { -1.0 } else { 1.0 }
}

impl StereoTools {
    /// Creates the effect.
    pub fn new(params: StereoToolsParams) -> Self {
        Self {
            matrix: stereo_matrix(&params).map(Smoothed::new),
            mono_gain: Smoothed::new(sign(params.invert_left)),
            channels: 0,
        }
    }
}

impl Effect for StereoTools {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.channels = channels;
        for s in self.matrix.iter_mut().chain([&mut self.mono_gain]) {
            s.prepare(sample_rate as f32, SMOOTH_MS);
        }
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        match self.channels {
            0 => {}
            1 => interleaved
                .iter_mut()
                .for_each(|x| *x *= self.mono_gain.next()),
            _ => {
                for frame in interleaved.chunks_exact_mut(self.channels) {
                    let [ll, lr, rl, rr] = self.matrix.each_mut().map(Smoothed::next);
                    let (l, r) = (frame[0], frame[1]);
                    frame[0] = l * ll + r * lr;
                    frame[1] = l * rl + r * rr;
                }
            }
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        for s in self.matrix.iter_mut().chain([&mut self.mono_gain]) {
            s.finish();
        }
    }

    fn update(&mut self, config: &EffectConfig) {
        let p = params_or_return!(config, StereoTools);
        for (s, v) in self.matrix.iter_mut().zip(stereo_matrix(p)) {
            s.set(v);
        }
        self.mono_gain.set(sign(p.invert_left));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo(p: StereoToolsParams, frame: [f32; 2]) -> [f32; 2] {
        let mut fx = StereoTools::new(p);
        fx.prepare(48_000, 2, 1);
        let mut f = frame;
        fx.process(&mut f);
        f
    }

    #[test]
    fn stereo_matrix_does_what_the_labels_say() {
        let d = StereoToolsParams::default;
        assert_eq!(stereo(d(), [0.5, -0.25]), [0.5, -0.25]);
        assert_eq!(
            stereo(StereoToolsParams { mono: true, ..d() }, [0.5, 0.0]),
            [0.25, 0.25]
        );
        assert_eq!(
            stereo(StereoToolsParams { swap: true, ..d() }, [0.5, 0.1]),
            [0.1, 0.5]
        );
        assert_eq!(
            stereo(
                StereoToolsParams {
                    width: 200.0,
                    ..d()
                },
                [1.0, 0.0]
            ),
            [1.5, -0.5]
        );
        assert_eq!(
            stereo(
                StereoToolsParams {
                    balance: 100.0,
                    ..d()
                },
                [1.0, 0.5]
            ),
            [0.0, 0.5]
        );
        let inverted = StereoToolsParams {
            invert_left: true,
            ..d()
        };
        assert_eq!(stereo(inverted, [1.0, 0.5]), [-1.0, 0.5]);
    }

    #[test]
    fn gain_changes_glide() {
        let mut g = Gain::new(GainParams::default());
        g.prepare(48_000, 1, 480);
        g.update(&GainParams { gain_db: 20.0 }.into());
        let mut block = vec![0.1f32; 2000];
        g.process(&mut block);
        assert!((block[1999] - 1.0).abs() < 1e-5);
        assert!(block.windows(2).all(|w| (w[1] - w[0]).abs() < 0.002));
    }
}
