//! How strong each frequency is at each moment.

use deck_dsp::analysis::PowerSpectrum;

/// The length of a frame in samples. A bin is 7.8125 Hz wide with it.
pub const WINDOW: usize = 2048;
/// The way from one frame to the next, which makes 125 a second.
pub const HOP: usize = 128;
/// The silence that is put before the sound, and as much behind it.
pub const PADDING: usize = WINDOW - HOP;

/// The power of every bin in every frame.
pub struct Spectrogram {
    power: Vec<f32>,
    bins: usize,
}

impl Spectrogram {
    /// Measures a sound. The first frame ends 128 samples after its beginning.
    pub fn of(sound: &[f32]) -> Self {
        let silence = [0.0; PADDING];
        let padded = [&silence, sound, &silence].concat();
        let mut spectrum = PowerSpectrum::new(WINDOW);
        let mut power = Vec::new();
        for piece in padded.windows(WINDOW).step_by(HOP) {
            power.extend(spectrum.measure(piece).iter().map(|p| 2.0 * p));
        }
        Self {
            power,
            bins: WINDOW / 2 + 1,
        }
    }

    pub fn frames(&self) -> usize {
        self.power.len() / self.bins
    }

    pub fn power(&self, frame: usize, bin: usize) -> f32 {
        self.power[frame * self.bins + bin]
    }

    /// From measured values, a list for each frame.
    #[cfg(test)]
    pub fn from_frames(frames: &[Vec<f32>]) -> Self {
        Self {
            power: frames.concat(),
            bins: frames[0].len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_seconds_are_1515_frames() {
        assert_eq!(Spectrogram::of(&[0.0; 192_000]).frames(), 1515);
        // Nothing is left of the last hop if it is not whole.
        assert_eq!(Spectrogram::of(&[0.0; 192_127]).frames(), 1515);
        assert_eq!(Spectrogram::of(&[0.0; 192_128]).frames(), 1516);
    }
}
