//! Real FFT with its scratch space, a short-time Fourier transform and a spectral envelope.

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub type Bin = Complex<f32>;

/// A forward and inverse real FFT of one size that never allocates after construction.
#[derive(Clone)]
pub struct Fft {
    len: usize,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Bin>,
}

impl Fft {
    pub fn new(len: usize) -> Self {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(len);
        let inverse = planner.plan_fft_inverse(len);
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        Self {
            len,
            forward,
            inverse,
            scratch: vec![Bin::default(); scratch],
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn bins(&self) -> usize {
        self.len / 2 + 1
    }

    /// Transforms `time` (its content is lost) into `bins()` values.
    pub fn forward(&mut self, time: &mut [f32], spectrum: &mut [Bin]) {
        let done = self
            .forward
            .process_with_scratch(time, spectrum, &mut self.scratch);
        debug_assert!(done.is_ok(), "buffer sizes come from this struct");
    }

    /// Transforms back (the spectrum's content is lost), scaled so a round trip is the identity.
    pub fn inverse(&mut self, spectrum: &mut [Bin], time: &mut [f32]) {
        // The first and last bin of a real signal have no imaginary part.
        spectrum[0].im = 0.0;
        spectrum[self.len / 2].im = 0.0;
        let done = self
            .inverse
            .process_with_scratch(spectrum, time, &mut self.scratch);
        debug_assert!(done.is_ok(), "buffer sizes come from this struct");
        let scale = 1.0 / self.len as f32;
        time.iter_mut().for_each(|x| *x *= scale);
    }
}

pub fn hann(len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| {
            let x = std::f64::consts::PI * n as f64 / len as f64;
            (x.sin() * x.sin()) as f32
        })
        .collect()
}

/// Picks the FFT size that lasts about as long as `at_48k` samples do at 48 kHz.
pub fn scaled_size(at_48k: usize, sample_rate: f32) -> usize {
    let exact = at_48k as f32 * sample_rate / 48_000.0;
    let power = exact.max(64.0).log2().round() as u32;
    1 << power
}

/// Windowed overlap-add analysis and synthesis, one sample at a time. The latency is the FFT size.
pub struct Stft {
    fft: Fft,
    channels: usize,
    hop: usize,
    until_next: usize,
    pos: usize,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Bin>,
}

impl Stft {
    /// `hop` must be at most a quarter of `len` for exact reconstruction.
    pub fn new(channels: usize, len: usize, hop: usize) -> Self {
        let fft = Fft::new(len);
        Self {
            channels,
            hop,
            until_next: hop,
            pos: 0,
            window: hann(len),
            input: vec![0.0; len * channels],
            output: vec![0.0; len * channels],
            frame: vec![0.0; len],
            spectrum: vec![Bin::default(); fft.bins()],
            fft,
        }
    }

    pub fn latency(&self) -> usize {
        self.fft.len()
    }

    /// Changes the hop from the next frame on.
    pub fn set_hop(&mut self, hop: usize) {
        self.hop = hop.clamp(1, self.fft.len());
        self.until_next = self.until_next.min(self.hop);
    }

    /// Replaces every sample by the resynthesis; `edit` changes the spectrum of each channel.
    pub fn process(&mut self, interleaved: &mut [f32], mut edit: impl FnMut(usize, &mut [Bin])) {
        let len = self.fft.len();
        for samples in interleaved.chunks_exact_mut(self.channels) {
            for (ch, x) in samples.iter_mut().enumerate() {
                let i = ch * len + self.pos;
                self.input[i] = *x;
                *x = std::mem::take(&mut self.output[i]);
            }
            self.pos = (self.pos + 1) % len;
            self.until_next -= 1;
            if self.until_next == 0 {
                self.until_next = self.hop;
                for ch in 0..self.channels {
                    self.frame(ch, &mut edit);
                }
            }
        }
    }

    fn frame(&mut self, ch: usize, edit: &mut impl FnMut(usize, &mut [Bin])) {
        let len = self.fft.len();
        let input = &self.input[ch * len..][..len];
        let split = len - self.pos;
        // Oldest sample first.
        self.frame[..split].copy_from_slice(&input[self.pos..]);
        self.frame[split..].copy_from_slice(&input[..self.pos]);
        for (x, w) in self.frame.iter_mut().zip(&self.window) {
            *x *= w;
        }
        self.fft.forward(&mut self.frame, &mut self.spectrum);
        edit(ch, &mut self.spectrum);
        self.fft.inverse(&mut self.spectrum, &mut self.frame);
        // The squared Hann window sums to 3/8 of its length per hop.
        let norm = self.hop as f32 / (0.375 * len as f32);
        let output = &mut self.output[ch * len..][..len];
        let (first, second) = self.frame.split_at(split);
        let (w1, w2) = self.window.split_at(split);
        let (wrapped, direct) = output.split_at_mut(self.pos);
        for ((o, x), w) in direct.iter_mut().zip(first).zip(w1) {
            *o = super::flush(*o + x * w * norm);
        }
        for ((o, x), w) in wrapped.iter_mut().zip(second).zip(w2) {
            *o = super::flush(*o + x * w * norm);
        }
    }

    pub fn reset(&mut self) {
        self.input.fill(0.0);
        self.output.fill(0.0);
        self.until_next = self.hop;
        self.pos = 0;
    }
}

/// Estimates the smooth outline of a spectrum (the formants) with an iterated cepstral lifter.
pub struct Envelope {
    fft: Fft,
    lifter: Vec<f32>,
    spectrum: Vec<Bin>,
    cepstrum: Vec<f32>,
    /// Natural logarithm of the magnitudes, floored.
    log_mag: Vec<f32>,
    env: Vec<f32>,
    /// Reach of the peak widening in bins, about 90 Hz.
    widen: usize,
}

impl Envelope {
    pub fn new(len: usize, sample_rate: f32) -> Self {
        let fft = Fft::new(len);
        // Keep detail broader than about 600 Hz: formants stay, voice harmonics go.
        let cutoff = ((sample_rate / 600.0) as usize).clamp(8, len / 4);
        let lifter = (0..len)
            .map(|n| {
                let q = n.min(len - n);
                if q >= cutoff {
                    0.0
                } else {
                    // Half-cosine taper towards the cutoff avoids ringing in the envelope.
                    let x = q as f32 / cutoff as f32;
                    0.5 + 0.5 * (std::f32::consts::PI * x * x).cos()
                }
            })
            .collect();
        let bins = fft.bins();
        Self {
            fft,
            lifter,
            spectrum: vec![Bin::default(); bins],
            cepstrum: vec![0.0; len],
            log_mag: vec![0.0; bins],
            env: vec![0.0; bins],
            widen: (90.0 * len as f32 / sample_rate).round() as usize,
        }
    }

    /// Returns the envelope of the magnitudes as natural logarithms.
    pub fn estimate(&mut self, magnitudes: &[f32]) -> &[f32] {
        // Widening every harmonic first closes most of the valleys between them.
        let last = magnitudes.len() - 1;
        for (k, l) in self.log_mag.iter_mut().enumerate() {
            let near = &magnitudes[k.saturating_sub(self.widen)..=(k + self.widen).min(last)];
            *l = (near.iter().fold(0.0f32, |a, b| a.max(*b)) + 1e-7).ln();
        }
        self.env.copy_from_slice(&self.log_mag);
        // Raising the valleys to the previous estimate pulls the envelope up to the harmonics.
        for pass in 0..3 {
            for ((s, l), e) in self.spectrum.iter_mut().zip(&self.log_mag).zip(&self.env) {
                *s = Bin::new(if pass == 0 { *l } else { l.max(*e) }, 0.0);
            }
            self.fft.inverse(&mut self.spectrum, &mut self.cepstrum);
            for (c, w) in self.cepstrum.iter_mut().zip(&self.lifter) {
                *c *= w;
            }
            self.fft.forward(&mut self.cepstrum, &mut self.spectrum);
            for (e, s) in self.env.iter_mut().zip(&self.spectrum) {
                *e = s.re;
            }
        }
        &self.env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stft_without_edits_is_a_pure_delay() {
        let mut stft = Stft::new(2, 1024, 256);
        let input: Vec<f32> = (0..16_000)
            .map(|n| ((n * n) as f32 * 0.001).sin())
            .collect();
        let mut out = input.clone();
        stft.process(&mut out, |_, _| {});
        let delay = stft.latency() * 2;
        for n in delay + 4096..input.len() {
            assert!((out[n] - input[n - delay]).abs() < 1e-4, "{n}");
        }
    }

    #[test]
    fn envelope_follows_formants_not_harmonics() {
        let (len, sr) = (2048, 48_000.0);
        let mut env = Envelope::new(len, sr);
        // Harmonics of 200 Hz under a broad resonance at 1500 Hz.
        let shape = |f: f32| (-((f - 1500.0) / 900.0).powi(2)).exp() * 10.0 + 0.1;
        let mags: Vec<f32> = (0..=len / 2)
            .map(|k| {
                let f = k as f32 * sr / len as f32;
                let harmonic = (f / 200.0 - (f / 200.0).round()).abs() * 200.0;
                shape(f) * (-(harmonic / 25.0).powi(2)).exp().max(1e-3)
            })
            .collect();
        let e = env.estimate(&mags);
        let at = |f: f32| e[(f * len as f32 / sr) as usize].exp();
        assert!(at(1500.0) > 4.0 && at(1500.0) < 20.0, "{}", at(1500.0));
        assert!(at(1600.0) / at(1700.0) < 1.6);
        assert!(at(1500.0) / at(4000.0) > 10.0);
    }
}
