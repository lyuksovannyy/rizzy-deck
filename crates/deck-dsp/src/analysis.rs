//! Looking at a recorded sound as a whole. Not for the audio thread.

use crate::util::fft::{Bin, Fft, hann};

pub use crate::util::resample::resample_all;

/// Measures how strong each frequency is in pieces of a sound, through a Hann window.
pub struct PowerSpectrum {
    fft: Fft,
    window: Vec<f32>,
    frame: Vec<f32>,
    bins: Vec<Bin>,
    power: Vec<f32>,
}

impl PowerSpectrum {
    /// For pieces of `len` samples, which should be a power of two.
    pub fn new(len: usize) -> Self {
        let fft = Fft::new(len);
        Self {
            window: hann(len),
            frame: vec![0.0; len],
            bins: vec![Bin::default(); fft.bins()],
            power: vec![0.0; fft.bins()],
            fft,
        }
    }

    /// The squared magnitudes of the unscaled transform, from 0 Hz up to half the sample rate. A sine
    /// of amplitude 1 in the middle of a bin gives `(len / 4)²` there.
    ///
    /// A piece that is too short is followed by silence; what is too much is left out.
    pub fn measure(&mut self, piece: &[f32]) -> &[f32] {
        self.frame.fill(0.0);
        for ((slot, x), w) in self.frame.iter_mut().zip(piece).zip(&self.window) {
            *slot = x * w;
        }
        self.fft.forward(&mut self.frame, &mut self.bins);
        for (power, bin) in self.power.iter_mut().zip(&self.bins) {
            *power = bin.norm_sqr();
        }
        &self.power
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    #[test]
    fn a_sine_is_as_strong_as_documented() {
        let mut spectrum = PowerSpectrum::new(2048);
        let power = spectrum.measure(&sine(1000.0, 16_000, 2048)).to_vec();
        assert_eq!(power.len(), 1025);
        let expected = 512.0f32 * 512.0;
        assert!((power[128] / expected - 1.0).abs() < 1e-4, "{}", power[128]);
        // The window spreads it over the neighbors, with half the amplitude, and no further.
        for near in [127, 129] {
            assert!((power[near] / expected - 0.25).abs() < 1e-4);
        }
        assert!(power[..126].iter().chain(&power[131..]).all(|p| *p < 1e-3));
    }

    #[test]
    fn a_short_piece_is_followed_by_silence() {
        let mut spectrum = PowerSpectrum::new(256);
        let piece = sine(1000.0, 16_000, 100);
        let padded: Vec<f32> = piece.iter().copied().chain([0.0; 200]).collect();
        // Something else first, which must not be left over.
        spectrum.measure(&[1.0; 256]);
        let short = spectrum.measure(&piece).to_vec();
        assert_eq!(short, spectrum.measure(&padded));
    }
}
