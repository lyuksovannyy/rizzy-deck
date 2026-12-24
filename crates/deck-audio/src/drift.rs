//! The control loop that keeps two clocks together.

/// The most the resampling ratio is bent, as a fraction. Half a percent is far more than any two
/// crystals disagree, and still less than a tenth of a semitone.
pub(crate) const MAX_CORRECTION: f64 = 0.005;

/// Damping of the loop; 0.707 settles without ringing.
const DAMPING: f64 = 0.707;
/// Loop bandwidth in radians per second (0.05 Hz). Slow, so jitter is not heard as vibrato.
const BANDWIDTH: f64 = 0.314;
/// Time constant of the filter in front of the loop, in seconds.
const SMOOTHING: f64 = 0.4;

/// A PI controller: takes how much too full a buffer is, in seconds, and says how much faster it
/// must be read, as a fraction of the nominal rate.
///
/// The integral part ends up holding the difference between the two clocks, so in the steady state
/// the buffer sits exactly at its target.
#[derive(Debug, Clone, Default)]
pub(crate) struct DriftController {
    error: f64,
    integral: f64,
}

impl DriftController {
    /// Feeds one measurement taken `dt` seconds after the last one.
    pub fn update(&mut self, error: f64, dt: f64) -> f64 {
        self.error += (error - self.error) * dt / (SMOOTHING + dt);
        self.integral = (self.integral + BANDWIDTH * BANDWIDTH * self.error * dt)
            .clamp(-MAX_CORRECTION, MAX_CORRECTION);
        self.correction()
    }

    /// The correction of the last [`Self::update`].
    pub fn correction(&self) -> f64 {
        (self.integral + 2.0 * DAMPING * BANDWIDTH * self.error)
            .clamp(-MAX_CORRECTION, MAX_CORRECTION)
    }

    /// Forgets the momentary error after the buffer was refilled, and keeps the learned clock
    /// difference.
    pub fn relax(&mut self) {
        self.error = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer filled `drift` too fast and read with the correction applied.
    fn simulate(drift: f64, seconds: f64, noise: f64) -> (f64, f64) {
        let mut control = DriftController::default();
        let (mut fill, dt) = (0.0, 0.005);
        let mut seed = 1u32;
        for _ in 0..(seconds / dt) as usize {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let jitter = (f64::from(seed) / f64::from(u32::MAX) - 0.5) * noise;
            let correction = control.update(fill + jitter, dt);
            fill += (drift - correction) * dt;
        }
        (fill, control.integral)
    }

    #[test]
    fn it_learns_the_clock_difference_and_leaves_no_offset() {
        for ppm in [-300.0, -50.0, 0.0, 120.0, 1000.0] {
            let (fill, integral) = simulate(ppm * 1e-6, 90.0, 0.0);
            assert!((integral * 1e6 - ppm).abs() < 1.0, "{ppm}: {integral}");
            assert!(fill.abs() < 1e-5, "{ppm}: {fill}");
        }
    }

    #[test]
    fn jitter_barely_reaches_the_ratio() {
        // 5 ms of jitter on every measurement.
        let (fill, integral) = simulate(100e-6, 120.0, 0.005);
        assert!((integral * 1e6 - 100.0).abs() < 60.0, "{integral}");
        assert!(fill.abs() < 0.001, "{fill}");
    }

    #[test]
    fn the_correction_is_bounded_and_recovers() {
        let mut control = DriftController::default();
        for _ in 0..10_000 {
            assert!(control.update(10.0, 0.01).abs() <= MAX_CORRECTION);
        }
        for _ in 0..10_000 {
            control.update(-0.01, 0.01);
        }
        assert!(control.correction() < 0.0, "the integral does not wind up");
    }
}
