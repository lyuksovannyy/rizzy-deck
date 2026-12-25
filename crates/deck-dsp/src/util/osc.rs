//! Low-frequency oscillators, audio oscillators and noise.

use std::f32::consts::TAU;

choice_enum! {
    /// Shape of a modulation oscillator.
    LfoShape {
        /// Smooth.
        Sine = "Sine",
        /// Straight up and down.
        Triangle = "Triangle",
        /// Two levels, with edges rounded over 2% of the cycle to avoid clicks.
        Square = "Square",
        /// A ramp that falls back quickly.
        Saw = "Saw",
    }
}

/// A phase counter in turns (0 to 1).
#[derive(Clone, Copy, Debug, Default)]
pub struct Phasor {
    phase: f32,
}

impl Phasor {
    /// Returns the current phase and moves on by `increment` turns.
    #[inline]
    pub fn next(&mut self, increment: f32) -> f32 {
        let p = self.phase;
        self.phase += increment;
        self.phase -= self.phase.floor();
        p
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
    }
}

/// Sine of a phase in turns.
#[inline]
pub fn sine(phase: f32) -> f32 {
    (phase * TAU).sin()
}

/// Value of an LFO shape in -1..=1 at a phase in turns (any value).
#[inline]
pub fn lfo(shape: LfoShape, phase: f32) -> f32 {
    let p = phase - phase.floor();
    match shape {
        LfoShape::Sine => sine(p),
        LfoShape::Triangle => 1.0 - 4.0 * ((p + 0.25).fract() - 0.5).abs(),
        // A clipped triangle: flat tops joined by short ramps.
        LfoShape::Square => {
            ((1.0 - 4.0 * ((p + 0.25).fract() - 0.5).abs()) * 25.0).clamp(-1.0, 1.0)
        }
        LfoShape::Saw => {
            if p < 0.96 {
                2.0 * p / 0.96 - 1.0
            } else {
                1.0 - 2.0 * (p - 0.96) / 0.04
            }
        }
    }
}

/// Smooths the corner of a saw or pulse around its jump (polynomial band-limited step).
#[inline]
pub fn poly_blep(phase: f32, increment: f32) -> f32 {
    if phase < increment {
        let t = phase / increment;
        t + t - t * t - 1.0
    } else if phase > 1.0 - increment {
        let t = (phase - 1.0) / increment;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

/// White noise from a xorshift generator.
#[derive(Clone, Copy, Debug)]
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    /// A uniform value in -1..1.
    #[inline]
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as i32 as f32 * (1.0 / 2_147_483_648.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfo_shapes_stay_in_range_and_are_continuous() {
        for shape in LfoShape::ALL {
            let mut last = lfo(*shape, 0.0);
            for n in 1..=20_000 {
                let v = lfo(*shape, n as f32 / 10_000.0);
                assert!((-1.0001..=1.0001).contains(&v));
                assert!((v - last).abs() < 0.02, "{shape:?} jumps at {n}");
                last = v;
            }
        }
    }

    #[test]
    fn noise_is_centered() {
        let mut n = Noise::new(7);
        let mean: f32 = (0..100_000).map(|_| n.next()).sum::<f32>() / 100_000.0;
        assert!(mean.abs() < 0.02);
    }
}
