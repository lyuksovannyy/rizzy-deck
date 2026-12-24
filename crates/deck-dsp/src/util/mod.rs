//! Building blocks shared by the effects.

pub mod biquad;
pub mod delay;
pub(crate) mod fft;
pub(crate) mod osc;
pub(crate) mod oversample;
pub(crate) mod resample;
pub(crate) mod smooth;

/// Converts decibels to a linear amplitude factor.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    (db * (std::f32::consts::LN_10 / 20.0)).exp()
}

/// Converts a linear amplitude to decibels, with a floor of -200 dB.
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.abs().max(1e-10).log10()
}

/// Zeroes values too small to hear, before they decay into slow denormal numbers.
#[inline]
pub(crate) fn flush(x: f32) -> f32 {
    if x.abs() < 1e-15 { 0.0 } else { x }
}

/// One-pole smoothing coefficient that covers 63% of a step in `seconds`.
#[inline]
pub(crate) fn time_coeff(seconds: f32, sample_rate: f32) -> f32 {
    if seconds <= 0.0 {
        0.0
    } else {
        (-1.0 / (seconds * sample_rate)).exp()
    }
}

/// Converts milliseconds to a whole number of samples.
#[inline]
pub(crate) fn ms_to_samples(ms: f32, sample_rate: f32) -> usize {
    (ms * 0.001 * sample_rate).round().max(0.0) as usize
}

/// Dot product in eight lanes, so the compiler can use SIMD without reordering float maths itself.
#[inline]
pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let (ca, ra) = a.as_chunks::<8>();
    let (cb, rb) = b.as_chunks::<8>();
    for (x, y) in ca.iter().zip(cb) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    let tail: f32 = ra.iter().zip(rb).map(|(x, y)| x * y).sum();
    lanes.iter().sum::<f32>() + tail
}
