//! Spectrum analyzer.
//!
//! The audio thread only copies samples into a wait-free ring ([`SpectrumTap`]); the FFT runs on
//! the thread that draws ([`SpectrumAnalyzer`]). While nobody looks, the tap costs one atomic read.

use crate::util::fft::{Bin, Fft, hann};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Settings of a [`SpectrumAnalyzer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectrumConfig {
    /// FFT size, rounded up to a power of two from 256 to 32768. Default 4096.
    pub fft_size: usize,
    /// Number of output values, spread evenly over the logarithm of the frequency. Default 96.
    pub bins: usize,
    /// Lowest frequency in Hz. Default 20.
    pub min_hz: f32,
    /// Highest frequency in Hz. Default 20000.
    pub max_hz: f32,
    /// How fast a value falls after a peak, in dB per second. Default 40.
    pub fall_db_s: f32,
}

impl Default for SpectrumConfig {
    fn default() -> Self {
        Self {
            fft_size: 4096,
            bins: 96,
            min_hz: 20.0,
            max_hz: 20_000.0,
            fall_db_s: 40.0,
        }
    }
}

/// Lowest value the analyzer reports, in dB.
pub const SPECTRUM_FLOOR_DB: f32 = -120.0;

/// The audio side: feeds samples to an analyzer. Real-time safe.
#[derive(Debug)]
pub struct SpectrumTap {
    producer: rtrb::Producer<f32>,
    active: Arc<AtomicBool>,
    channels: usize,
}

/// The drawing side: turns the latest samples into log-frequency bins.
pub struct SpectrumAnalyzer {
    consumer: rtrb::Consumer<f32>,
    active: Arc<AtomicBool>,
    config: SpectrumConfig,
    sample_rate: f32,
    fft: Fft,
    window: Vec<f32>,
    /// Scales a full-scale sine to 0 dB.
    norm: f32,
    history: Vec<f32>,
    pos: usize,
    frame: Vec<f32>,
    spectrum: Vec<Bin>,
    magnitudes: Vec<f32>,
    values: Vec<f32>,
}

/// Creates a connected tap and analyzer. The analyzer starts active.
pub fn spectrum(
    sample_rate: u32,
    channels: usize,
    config: SpectrumConfig,
) -> (SpectrumTap, SpectrumAnalyzer) {
    let size = config.fft_size.clamp(256, 32_768).next_power_of_two();
    let config = SpectrumConfig {
        fft_size: size,
        bins: config.bins.max(1),
        min_hz: config.min_hz.max(1.0),
        max_hz: config
            .max_hz
            .min(sample_rate as f32 / 2.0)
            .max(config.min_hz.max(1.0) * 1.01),
        ..config
    };
    // Room for a quarter of a second or two windows, whichever is more.
    let (producer, consumer) = rtrb::RingBuffer::new((sample_rate as usize / 4).max(2 * size));
    let active = Arc::new(AtomicBool::new(true));
    let fft = Fft::new(size);
    let window = hann(size);
    let tap = SpectrumTap {
        producer,
        active: Arc::clone(&active),
        channels,
    };
    let analyzer = SpectrumAnalyzer {
        consumer,
        active,
        sample_rate: sample_rate as f32,
        norm: 2.0 / window.iter().sum::<f32>(),
        window,
        history: vec![0.0; size],
        pos: 0,
        frame: vec![0.0; size],
        spectrum: vec![Bin::default(); fft.bins()],
        magnitudes: vec![0.0; fft.bins()],
        values: vec![SPECTRUM_FLOOR_DB; config.bins],
        fft,
        config,
    };
    (tap, analyzer)
}

impl SpectrumTap {
    /// Copies the average of all channels. Samples are dropped while the ring is full, which only
    /// happens when the analyzer is not being read.
    pub fn process(&mut self, interleaved: &[f32]) {
        if self.channels == 0 || !self.active.load(Relaxed) {
            return;
        }
        let scale = 1.0 / self.channels as f32;
        for frame in interleaved.chunks_exact(self.channels) {
            if self
                .producer
                .push(frame.iter().sum::<f32>() * scale)
                .is_err()
            {
                return;
            }
        }
    }
}

impl SpectrumAnalyzer {
    /// Turns the tap on or off, for example while the window is hidden.
    pub fn set_active(&mut self, active: bool) {
        self.active.store(active, Relaxed);
        if !active {
            while self.consumer.pop().is_ok() {}
            self.history.fill(0.0);
            self.values.fill(SPECTRUM_FLOOR_DB);
        }
    }

    /// Center frequency of output value `index`.
    pub fn frequency(&self, index: usize) -> f32 {
        self.edge(index as f32 + 0.5)
    }

    /// Settings in use, after rounding.
    pub fn config(&self) -> &SpectrumConfig {
        &self.config
    }

    fn edge(&self, at: f32) -> f32 {
        let c = &self.config;
        c.min_hz * (c.max_hz / c.min_hz).powf(at / c.bins as f32)
    }

    /// Reads the new samples and returns the current spectrum in dBFS, one value per bin. A
    /// full-scale sine reads 0 dB. `elapsed` is the time since the last call in seconds.
    pub fn update(&mut self, elapsed: f32) -> &[f32] {
        while let Ok(x) = self.consumer.pop() {
            self.history[self.pos] = x;
            self.pos = (self.pos + 1) % self.history.len();
        }
        let split = self.history.len() - self.pos;
        self.frame[..split].copy_from_slice(&self.history[self.pos..]);
        self.frame[split..].copy_from_slice(&self.history[..self.pos]);
        for (x, w) in self.frame.iter_mut().zip(&self.window) {
            *x *= w;
        }
        self.fft.forward(&mut self.frame, &mut self.spectrum);
        for (m, s) in self.magnitudes.iter_mut().zip(&self.spectrum) {
            *m = s.norm() * self.norm;
        }
        let per_hz = self.fft.len() as f32 / self.sample_rate;
        let last = self.magnitudes.len() - 1;
        let fall = self.config.fall_db_s * elapsed.max(0.0);
        for i in 0..self.config.bins {
            let (from, to) = (
                self.edge(i as f32) * per_hz,
                self.edge(i as f32 + 1.0) * per_hz,
            );
            let first = from.ceil() as usize;
            let level = if (first as f32) < to {
                // The strongest FFT bin in the range, so narrow tones keep their height.
                let end = (to.ceil() as usize).min(last + 1);
                self.magnitudes[first.min(last)..end.max(first.min(last) + 1)]
                    .iter()
                    .fold(0.0, |a: f32, b| a.max(*b))
            } else {
                // Several output values share one FFT bin: interpolate.
                let at = 0.5 * (from + to);
                let k = (at as usize).min(last - 1);
                let t = at - k as f32;
                self.magnitudes[k] * (1.0 - t) + self.magnitudes[k + 1] * t
            };
            let db = 20.0 * level.max(1e-6).log10();
            self.values[i] = db.max(self.values[i] - fall).max(SPECTRUM_FLOOR_DB);
        }
        &self.values
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{sine, spread};

    #[test]
    fn sine_peaks_in_its_bin_at_its_level() {
        for freq in [100.0, 1000.0, 9000.0] {
            let (mut tap, mut analyzer) = spectrum(48_000, 2, SpectrumConfig::default());
            let tone: Vec<f32> = sine(freq, 48_000, 8000).iter().map(|x| x * 0.5).collect();
            tap.process(&spread(&tone, 2));
            let values = analyzer.update(0.016).to_vec();
            let best = (0..values.len())
                .max_by(|a, b| values[*a].total_cmp(&values[*b]))
                .unwrap();
            assert!((analyzer.frequency(best) / freq).ln().abs() < 0.1, "{freq}");
            assert!((values[best] + 6.0).abs() < 1.6, "{freq}: {}", values[best]);
            assert!(values[95] < -70.0);
        }
    }

    #[test]
    fn values_fall_at_the_set_speed_and_inactive_taps_stay_silent() {
        let (mut tap, mut analyzer) = spectrum(48_000, 1, SpectrumConfig::default());
        tap.process(&sine(1000.0, 48_000, 8000));
        let top = |v: &[f32]| v.iter().fold(-200.0, |a: f32, b| a.max(*b));
        let first = top(analyzer.update(0.0));
        tap.process(&vec![0.0; 8000]);
        let second = top(analyzer.update(0.5));
        assert!((first - second - 20.0).abs() < 0.5);
        analyzer.set_active(false);
        tap.process(&sine(1000.0, 48_000, 8000));
        assert_eq!(top(analyzer.update(0.0)), SPECTRUM_FLOOR_DB);
    }
}
