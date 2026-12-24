//! Signals and measurements for the unit tests.

use crate::effect::Effect;
use crate::util::fft::{Bin, Fft, hann};
use std::f64::consts::TAU;

/// A mono sine with amplitude 1.
pub fn sine(freq: f32, sample_rate: u32, len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| (TAU * f64::from(freq) * n as f64 / f64::from(sample_rate)).sin() as f32)
        .collect()
}

/// Copies a mono signal to every channel.
pub fn spread(mono: &[f32], channels: usize) -> Vec<f32> {
    mono.iter()
        .flat_map(|x| std::iter::repeat_n(*x, channels))
        .collect()
}

pub fn channel(interleaved: &[f32], channels: usize, index: usize) -> Vec<f32> {
    interleaved
        .iter()
        .skip(index)
        .step_by(channels)
        .copied()
        .collect()
}

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt() as f32
}

pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |p, v| p.max(v.abs()))
}

/// Highest level between the samples in dB, by plain interpolation to eight times the rate with 128
/// taps per step and a parabola on top. Shares no code with the limiter. The outer 64 samples only
/// serve as neighbors, because a signal that is cut off there would overshoot.
pub fn true_peak_db(x: &[f32]) -> f32 {
    const HALF: isize = 64;
    let kernels: Vec<Vec<f64>> = (0..8)
        .map(|phase| {
            (1 - HALF..=HALF)
                .map(|k| {
                    let t = k as f64 - f64::from(phase) / 8.0;
                    let sinc = if t == 0.0 {
                        1.0
                    } else {
                        (TAU / 2.0 * t).sin() / (TAU / 2.0 * t)
                    };
                    sinc * (0.5 + 0.5 * (TAU / 2.0 * t / HALF as f64).cos())
                })
                .collect()
        })
        .collect();
    let (mut a, mut b, mut top) = (0.0f64, 0.0f64, 0.0f64);
    for n in HALF..x.len() as isize - HALF {
        for kernel in &kernels {
            let around = &x[(n + 1 - HALF) as usize..=(n + HALF) as usize];
            let c: f64 = around
                .iter()
                .zip(kernel)
                .map(|(x, w)| f64::from(*x) * w)
                .sum();
            top = top.max(c.abs());
            let bend = a - 2.0 * b + c;
            if b.abs() >= a.abs() && b.abs() >= c.abs() && bend != 0.0 {
                top = top.max((b - (a - c).powi(2) / (8.0 * bend)).abs());
            }
            (a, b) = (b, c);
        }
    }
    20.0 * top.max(1e-10).log10() as f32
}

/// Runs a signal through an effect in blocks of 480 frames.
pub fn run(fx: &mut dyn Effect, interleaved: &mut [f32], channels: usize) {
    for block in interleaved.chunks_mut(480 * channels) {
        fx.process(block);
    }
}

/// Steady-state gain in dB for a quiet sine at 48 kHz stereo.
pub fn gain_at(fx: &mut dyn Effect, freq: f32) -> f32 {
    let mono: Vec<f32> = sine(freq, 48_000, 48_000).iter().map(|x| x * 0.1).collect();
    let mut s = spread(&mono, 2);
    run(fx, &mut s, 2);
    20.0 * (rms(&s[48_000..]) / rms(&mono[24_000..])).log10()
}

/// Frequency of the strongest component between `low` and `high` Hz.
pub fn dominant(signal: &[f32], sample_rate: u32, low: f32, high: f32) -> f32 {
    let len = signal.len().next_power_of_two() / if signal.len().is_power_of_two() { 1 } else { 2 };
    let mut fft = Fft::new(len);
    let mut frame: Vec<f32> = signal[..len]
        .iter()
        .zip(hann(len))
        .map(|(x, w)| x * w)
        .collect();
    let mut spectrum = vec![Bin::default(); fft.bins()];
    fft.forward(&mut frame, &mut spectrum);
    let hz = sample_rate as f32 / len as f32;
    let mag = |k: usize| (spectrum[k].norm() + 1e-12).ln();
    let k = (((low / hz) as usize).max(1)..((high / hz) as usize).min(len / 2 - 1))
        .max_by(|a, b| mag(*a).total_cmp(&mag(*b)))
        .unwrap();
    let (a, b, c) = (mag(k - 1), mag(k), mag(k + 1));
    (k as f32 + 0.5 * (a - c) / (a - 2.0 * b + c)) * hz
}

/// Energy of a signal between two frequencies.
pub fn band_energy(signal: &[f32], sample_rate: u32, low: f32, high: f32) -> f32 {
    let len = (signal.len() + 1).next_power_of_two() / 2;
    let mut fft = Fft::new(len);
    let mut frame: Vec<f32> = signal[..len]
        .iter()
        .zip(hann(len))
        .map(|(x, w)| x * w)
        .collect();
    let mut spectrum = vec![Bin::default(); fft.bins()];
    fft.forward(&mut frame, &mut spectrum);
    let hz = sample_rate as f32 / len as f32;
    spectrum[(low / hz) as usize..((high / hz) as usize).min(len / 2)]
        .iter()
        .map(|b| b.norm_sqr())
        .sum::<f32>()
        / len as f32
}

/// A voice-like signal: a 130 Hz glottal pulse train through three formants, with syllables.
pub fn voice(sample_rate: u32, len: usize) -> Vec<f32> {
    use crate::util::biquad::{Coeffs, Shape, State};
    let sr = f64::from(sample_rate);
    let filters = [(600.0, 6.0), (1200.0, 9.0), (2600.0, 10.0)]
        .map(|(f, q)| Coeffs::design(Shape::BandPass, sr, f, q, 0.0));
    let mut states = [State::default(); 3];
    let mut phase = 0.0;
    (0..len)
        .map(|n| {
            let t = n as f64 / sr;
            phase += (130.0 + 8.0 * (TAU * 0.7 * t).sin()) / sr;
            let pulse = if phase >= 1.0 {
                phase -= 1.0;
                12.0
            } else {
                0.0
            };
            let syllable = (0.5 - 0.5 * (TAU * 3.0 * t).cos()).powf(0.7);
            let y: f64 = filters
                .iter()
                .zip(&mut states)
                .map(|(c, s)| s.tick(c, pulse))
                .sum();
            (y * syllable * 0.35) as f32
        })
        .collect()
}
