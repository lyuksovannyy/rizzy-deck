//! Automatic gain by perceived loudness.

use super::params_or_return;
use crate::config::EffectConfig;
use crate::effect::{Effect, Telemetry};
use crate::meter::LoudnessMeter;
use crate::util::db_to_gain;

params! {
    /// Settings of [`AutoGain`].
    AutoGainParams {
        /// Loudness to hold. Streams usually aim for -16, broadcast for -23.
        target_lufs: num(-18.0, -40.0, -8.0, "LUFS", Linear) "Target";
        /// Most amplification.
        max_boost_db: num(18.0, 0.0, 40.0, "dB", Linear) "Max Boost";
        /// Most attenuation.
        max_cut_db: num(18.0, 0.0, 40.0, "dB", Linear) "Max Cut";
        /// How fast the gain may move.
        speed_db_s: num(4.0, 0.5, 30.0, "dB/s", Log) "Speed";
        /// Quieter passages leave the gain where it is, so pauses are not turned into noise.
        gate_lufs: num(-50.0, -70.0, -20.0, "LUFS", Linear) "Gate";
    }
}

/// Holds speech at a loudness target, measured with the K-weighting of EBU R128.
///
/// The level estimate is the average of all momentary readings above the gate, weighted towards
/// the last few seconds. Put a [`Limiter`](super::dynamics::Limiter) behind it to catch peaks.
#[derive(Debug)]
pub struct AutoGain {
    p: AutoGainParams,
    channels: usize,
    sample_rate: f32,
    meter: Option<LoudnessMeter>,
    seen_blocks: u64,
    /// Averaged loudness while the signal is above the gate.
    level: Option<f32>,
    gain_db: f32,
    target_db: f32,
}

impl AutoGain {
    /// Creates the effect.
    pub fn new(p: AutoGainParams) -> Self {
        Self {
            p,
            channels: 0,
            sample_rate: 0.0,
            meter: None,
            seen_blocks: 0,
            level: None,
            gain_db: 0.0,
            target_db: 0.0,
        }
    }

    fn aim(&mut self) {
        if let Some(level) = self.level {
            self.target_db =
                (self.p.target_lufs - level).clamp(-self.p.max_cut_db, self.p.max_boost_db);
        }
    }
}

impl Effect for AutoGain {
    fn prepare(&mut self, sample_rate: u32, channels: usize, _: usize) {
        self.sample_rate = sample_rate as f32;
        self.channels = channels;
        self.meter = Some(LoudnessMeter::new(sample_rate, channels));
        self.reset();
    }

    fn process(&mut self, interleaved: &mut [f32]) {
        let Some(meter) = &mut self.meter else { return };
        if self.channels == 0 {
            return;
        }
        meter.process(interleaved);
        if meter.blocks() != self.seen_blocks {
            self.seen_blocks = meter.blocks();
            let now = meter.momentary();
            if now > self.p.gate_lufs {
                // About two seconds of memory; louder blocks count faster, so that a sudden shout
                // is turned down before a pause is turned up.
                self.level = Some(match self.level {
                    None => now,
                    Some(l) if now > l => l + (now - l) * 0.12,
                    Some(l) => l + (now - l) * 0.04,
                });
                self.aim();
            }
        }
        let step = self.p.speed_db_s / self.sample_rate;
        if self.gain_db == self.target_db {
            let gain = db_to_gain(self.gain_db);
            interleaved.iter_mut().for_each(|x| *x *= gain);
            return;
        }
        for frame in interleaved.chunks_exact_mut(self.channels) {
            self.gain_db += (self.target_db - self.gain_db).clamp(-step, step);
            let gain = db_to_gain(self.gain_db);
            frame.iter_mut().for_each(|x| *x *= gain);
        }
    }

    fn latency_samples(&self) -> usize {
        0
    }

    fn reset(&mut self) {
        if let Some(m) = &mut self.meter {
            m.reset();
        }
        self.level = None;
        self.gain_db = 0.0;
        self.target_db = 0.0;
    }

    fn update(&mut self, config: &EffectConfig) {
        self.p = params_or_return!(config, AutoGain).clone();
        self.aim();
    }

    fn telemetry(&self) -> Telemetry {
        Telemetry {
            gain_db: self.gain_db,
            ..Telemetry::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{run, sine, spread};

    #[test]
    fn reaches_the_target_from_both_sides() {
        for level in [-38.0, -5.0] {
            let mut fx = AutoGain::new(AutoGainParams {
                speed_db_s: 10.0,
                max_boost_db: 30.0,
                ..Default::default()
            });
            fx.prepare(48_000, 2, 480);
            let tone: Vec<f32> = sine(1000.0, 48_000, 48_000 * 8)
                .iter()
                .map(|x| x * db_to_gain(level))
                .collect();
            let mut s = spread(&tone, 2);
            run(&mut fx, &mut s, 2);
            let mut m = LoudnessMeter::new(48_000, 2);
            m.process(&s[96_000 * 7..]);
            assert!(
                (m.momentary() + 18.0).abs() < 0.3,
                "{level}: {}",
                m.momentary()
            );
        }
    }

    #[test]
    fn pauses_do_not_change_the_gain() {
        let mut fx = AutoGain::new(AutoGainParams::default());
        fx.prepare(48_000, 1, 480);
        let mut s: Vec<f32> = sine(1000.0, 48_000, 48_000 * 6)
            .iter()
            .map(|x| x * 0.03)
            .collect();
        run(&mut fx, &mut s, 1);
        let before = fx.telemetry().gain_db;
        let mut quiet: Vec<f32> = sine(1000.0, 48_000, 48_000 * 10)
            .iter()
            .map(|x| x * 0.0005)
            .collect();
        run(&mut fx, &mut quiet, 1);
        assert!(before > 5.0);
        assert!((fx.telemetry().gain_db - before).abs() < 1.5);
    }
}
