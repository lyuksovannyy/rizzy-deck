//! Levels, published by the mix thread without locks about thirty times a second.

use crate::gain::gain_to_db;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// How often a meter is updated, in Hz.
pub const METER_RATE: u32 = 30;

/// The level of a channel or mix over the last thirtieth of a second.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Meter {
    /// Highest sample of the left and right side, linear; above 1 is clipping.
    pub peak: [f32; 2],
    /// Root mean square of the left and right side, linear.
    pub rms: [f32; 2],
    /// How many blocks contained a sample beyond full scale since the start.
    pub clipped: u64,
}

impl Meter {
    /// Peak of both sides in decibels, from [`MIN_DB`](crate::gain::MIN_DB).
    pub fn peak_db(&self) -> [f32; 2] {
        self.peak.map(gain_to_db)
    }

    /// RMS of both sides in decibels, from [`MIN_DB`](crate::gain::MIN_DB).
    pub fn rms_db(&self) -> [f32; 2] {
        self.rms.map(gain_to_db)
    }
}

/// Where the mix thread publishes a [`Meter`].
#[derive(Debug, Default)]
pub(crate) struct MeterCell {
    peak: [AtomicU32; 2],
    rms: [AtomicU32; 2],
    clipped: AtomicU64,
}

impl MeterCell {
    pub fn load(&self) -> Meter {
        let load = |cells: &[AtomicU32; 2]| {
            [0, 1].map(|side| f32::from_bits(cells[side].load(Ordering::Relaxed)))
        };
        Meter {
            peak: load(&self.peak),
            rms: load(&self.rms),
            clipped: self.clipped.load(Ordering::Relaxed),
        }
    }
}

/// Collects samples on the mix thread.
pub(crate) struct MeterInput {
    cell: Arc<MeterCell>,
    peak: [f32; 2],
    sum: [f64; 2],
    frames: u32,
    window: u32,
}

impl MeterInput {
    pub fn new(cell: Arc<MeterCell>, sample_rate: u32) -> Self {
        Self {
            cell,
            peak: [0.0; 2],
            sum: [0.0; 2],
            frames: 0,
            window: (sample_rate / METER_RATE).max(1),
        }
    }

    /// Adds a block of mono or stereo frames.
    pub fn add(&mut self, samples: &[f32], channels: usize) {
        let mut highest = 0.0f32;
        for (side, (peak, sum)) in self.peak.iter_mut().zip(&mut self.sum).enumerate() {
            // Mono shows the same level on both sides.
            for sample in samples.iter().skip(side % channels).step_by(channels) {
                *peak = peak.max(sample.abs());
                *sum += f64::from(sample * sample);
            }
            highest = highest.max(*peak);
        }
        // `highest` covers the whole window; only look closer when it says there is something.
        if highest > 1.0 && samples.iter().any(|sample| sample.abs() > 1.0) {
            self.cell.clipped.fetch_add(1, Ordering::Relaxed);
        }
        self.frames += (samples.len() / channels) as u32;
        // Half a block of tolerance keeps the average rate right whatever the block size.
        if self.frames + (samples.len() / channels / 2) as u32 >= self.window {
            self.publish();
        }
    }

    fn publish(&mut self) {
        for side in 0..2 {
            let rms = (self.sum[side] / f64::from(self.frames)).sqrt() as f32;
            self.cell.peak[side].store(self.peak[side].to_bits(), Ordering::Relaxed);
            self.cell.rms[side].store(rms.to_bits(), Ordering::Relaxed);
        }
        self.peak = [0.0; 2];
        self.sum = [0.0; 2];
        self.frames = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sine_reads_its_peak_and_rms_per_side() {
        let cell = Arc::new(MeterCell::default());
        let mut input = MeterInput::new(cell.clone(), 48_000);
        let samples: Vec<f32> = (0..1_600)
            .flat_map(|i| {
                let x = (i as f32 * std::f32::consts::TAU / 100.0).sin();
                [x * 0.5, x * 0.25]
            })
            .collect();
        for block in samples.chunks(320) {
            input.add(block, 2);
        }
        let meter = cell.load();
        assert!((meter.peak[0] - 0.5).abs() < 1e-3);
        assert!((meter.peak[1] - 0.25).abs() < 1e-3);
        assert!((meter.rms[0] - 0.5 / 2f32.sqrt()).abs() < 1e-3);
        assert!((meter.peak_db()[0] + 6.02).abs() < 0.05);
        assert_eq!(meter.clipped, 0);
    }

    #[test]
    fn it_updates_about_thirty_times_a_second() {
        for block in [128usize, 240, 480, 1_024] {
            let cell = Arc::new(MeterCell::default());
            let mut input = MeterInput::new(cell, 48_000);
            let mut updates = 0;
            for _ in 0..48_000 / block {
                input.add(&vec![0.1; block], 1);
                updates += u32::from(input.frames == 0);
            }
            assert!((23..=36).contains(&updates), "{block}: {updates}");
        }
    }

    #[test]
    fn mono_fills_both_sides_and_clips_are_counted() {
        let cell = Arc::new(MeterCell::default());
        let mut input = MeterInput::new(cell.clone(), 30);
        input.add(&[0.5], 1);
        assert_eq!(cell.load().peak, [0.5, 0.5]);
        input.add(&[-1.5], 1);
        input.add(&[0.2], 1);
        assert_eq!(cell.load().clipped, 1);
        assert_eq!(cell.load().peak, [0.2, 0.2]);
    }
}
