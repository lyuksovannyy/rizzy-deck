//! Keeps a mix within full scale.

use super::Stereo;

/// Turns the volume down at once when the sum of several tracks would clip, and slowly up again.
#[derive(Debug, Clone)]
pub(crate) struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    /// Just below full scale, as lossy codecs overshoot a little.
    const CEILING: f32 = 0.98;
    /// Per sample: about 150 ms back to normal.
    const RELEASE: f32 = 0.0002;

    /// Limits samples in place.
    pub fn process(&mut self, samples: &mut [Stereo]) {
        for sample in samples {
            // One broken value must not turn the volume down forever.
            *sample = sample.map(|value| if value.is_finite() { value } else { 0.0 });
            self.gain += (1.0 - self.gain) * Self::RELEASE;
            let peak = sample[0].abs().max(sample[1].abs());
            if peak * self.gain > Self::CEILING {
                self.gain = Self::CEILING / peak;
            }
            *sample = sample.map(|value| value * self.gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_quiet_sound_alone_and_never_clips() {
        let mut limiter = Limiter::default();
        let mut quiet = [[0.5, -0.7]; 100];
        limiter.process(&mut quiet);
        assert_eq!(quiet, [[0.5, -0.7]; 100]);
        let mut loud: Vec<Stereo> = (0..1000)
            .map(|i| [(i as f32 * 0.1).sin() * 3.0; 2])
            .collect();
        limiter.process(&mut loud);
        assert!(loud.iter().all(|s| s[0].abs() <= 0.981));
        let mut broken = [[f32::NAN, 1.0], [f32::INFINITY, 0.0], [0.5, 0.5]];
        limiter.process(&mut broken);
        assert!(broken.iter().flatten().all(|s| s.is_finite()));
        assert!(broken[2][0] > 0.1);
    }
}
