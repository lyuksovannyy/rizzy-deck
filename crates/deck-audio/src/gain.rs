//! Decibels, fader positions and click-free gain changes.

use crate::error::AudioError;

/// A level at or below this is silence. It is the bottom of every fader.
pub const MIN_DB: f32 = -80.0;
/// The top of every fader.
pub const MAX_DB: f32 = 12.0;

/// Converts decibels to a linear factor. [`MIN_DB`] and below give exactly zero.
pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Converts a linear factor to decibels, never below [`MIN_DB`].
pub fn gain_to_db(gain: f32) -> f32 {
    if gain > 0.0 {
        (20.0 * gain.log10()).max(MIN_DB)
    } else {
        MIN_DB
    }
}

/// The level of a fader at `position`, from 0 (bottom) to 1 (top).
///
/// A cubic law, which spreads the useful range evenly: half way up is about -6 dB and 0 dB sits at
/// 63 percent.
pub fn fader_to_db(position: f32) -> f32 {
    let position = position.clamp(0.0, 1.0);
    if position <= 0.0 {
        return MIN_DB;
    }
    (MAX_DB + 60.0 * position.log10()).max(MIN_DB)
}

/// The inverse of [`fader_to_db`].
pub fn db_to_fader(db: f32) -> f32 {
    if db <= MIN_DB {
        return 0.0;
    }
    10f32.powf((db - MAX_DB) / 60.0).clamp(0.0, 1.0)
}

/// Clamps a level to the fader range; a NaN is an error.
pub(crate) fn check_db(db: f32) -> Result<f32, AudioError> {
    if db.is_nan() {
        return Err(AudioError::InvalidValue(
            "a level that is not a number".into(),
        ));
    }
    Ok(db.clamp(MIN_DB, MAX_DB))
}

/// A gain that moves to its target in a straight line instead of jumping.
#[derive(Debug, Clone)]
pub(crate) struct Ramp {
    current: f32,
    target: f32,
    step: f32,
    left: u32,
    length: u32,
}

impl Ramp {
    /// Starts settled at `value`; later changes take `length` frames.
    pub fn new(value: f32, length: u32) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
            left: 0,
            length: length.max(1),
        }
    }

    pub fn set(&mut self, target: f32) {
        if target != self.target {
            self.target = target;
            self.left = self.length;
            self.step = (target - self.current) / self.length as f32;
        }
    }

    /// Whether the output is silent and stays so.
    pub fn is_silent(&self) -> bool {
        self.left == 0 && self.current == 0.0
    }

    fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.current = if self.left == 0 {
                self.target
            } else {
                self.current + self.step
            };
        }
        self.current
    }

    /// Multiplies interleaved `samples` by the gain, one step per frame.
    pub fn apply(&mut self, samples: &mut [f32], channels: usize) {
        if self.left == 0 {
            if self.current != 1.0 {
                samples.iter_mut().for_each(|s| *s *= self.current);
            }
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            let gain = self.next();
            frame.iter_mut().for_each(|s| *s *= gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decibels_round_trip() {
        assert_eq!(db_to_gain(0.0), 1.0);
        assert!((db_to_gain(-6.0206) - 0.5).abs() < 1e-5);
        assert_eq!(db_to_gain(MIN_DB), 0.0);
        assert_eq!(db_to_gain(f32::NEG_INFINITY), 0.0);
        assert_eq!(gain_to_db(0.0), MIN_DB);
        for db in [-60.0, -20.0, 0.0, 12.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-3);
        }
    }

    #[test]
    fn the_fader_covers_the_range_and_inverts() {
        assert_eq!(fader_to_db(0.0), MIN_DB);
        assert_eq!(fader_to_db(1.0), MAX_DB);
        assert_eq!(db_to_fader(MIN_DB), 0.0);
        assert_eq!(db_to_fader(MAX_DB), 1.0);
        for i in 1..=20 {
            let position = i as f32 / 20.0;
            assert!((db_to_fader(fader_to_db(position)) - position).abs() < 1e-3);
        }
    }

    #[test]
    fn levels_are_clamped_and_nan_is_refused() {
        assert_eq!(check_db(100.0).unwrap(), MAX_DB);
        assert_eq!(check_db(f32::NEG_INFINITY).unwrap(), MIN_DB);
        assert!(check_db(f32::NAN).is_err());
    }

    #[test]
    fn a_ramp_is_monotonic_and_lands_exactly() {
        let mut ramp = Ramp::new(0.0, 100);
        assert!(ramp.is_silent());
        ramp.set(0.7);
        let mut samples = vec![1.0; 240];
        ramp.apply(&mut samples, 2);
        let left: Vec<f32> = samples.iter().step_by(2).copied().collect();
        assert!(
            left.windows(2)
                .all(|w| w[1] >= w[0] && w[1] - w[0] < 0.0071)
        );
        assert_eq!(left[99], 0.7);
        assert_eq!(left[119], 0.7);
        assert_eq!(samples[1], samples[0], "both sides move together");
    }

    #[test]
    fn a_ramp_can_be_redirected_midway_without_a_jump() {
        let mut ramp = Ramp::new(1.0, 100);
        ramp.set(0.0);
        let mut a = vec![1.0; 50];
        ramp.apply(&mut a, 1);
        ramp.set(1.0);
        let mut b = vec![1.0; 100];
        ramp.apply(&mut b, 1);
        assert!((b[0] - a[49]).abs() < 0.02);
        assert_eq!(b[99], 1.0);
    }
}
