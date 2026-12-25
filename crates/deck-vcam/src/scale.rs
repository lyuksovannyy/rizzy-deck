//! Separable scaling of 8-bit planes with a triangle filter: bilinear when enlarging, a weighted
//! average over the covered area when shrinking, so that small text does not turn into noise.

use std::ops::Range;

/// Weights are 2.14 fixed point.
const WEIGHT_BITS: u32 = 14;
/// Bits dropped after the horizontal pass, which leaves its results in 15 bits.
const ROW_SHIFT: u32 = 7;
const FINAL_SHIFT: u32 = 2 * WEIGHT_BITS - ROW_SHIFT;

/// Where the samples of a plane sit relative to the pixels of the picture, as the part of
/// `scale - 1` that the first output sample moves by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Siting {
    /// In the middle of the area a sample covers: all RGB and luma planes, and 4:2:0 chroma
    /// vertically.
    Center,
    /// At the left pixel of the pair a chroma sample covers.
    Left,
}

/// The filter along one direction: which source samples make up each output sample.
#[derive(Debug, Clone)]
pub(crate) struct Axis {
    /// First source sample of each output sample.
    first: Vec<usize>,
    /// `taps` weights for each output sample. Each group adds up to one.
    weights: Vec<u16>,
    taps: usize,
}

impl Axis {
    /// Maps `out` output samples to `len` source samples, beginning `start` samples into the source
    /// and moving `scale` samples per output sample. Beyond the edges the outermost sample repeats.
    pub fn new(len: usize, out: usize, start: f64, scale: f64, siting: Siting) -> Self {
        let radius = scale.max(1.0);
        let taps = ((2.0 * radius).ceil() as usize + 1).min(len);
        let phase = match siting {
            Siting::Center => 0.5,
            Siting::Left => 0.25,
        } * (scale - 1.0);
        let mut first = Vec::with_capacity(out);
        let mut weights = Vec::with_capacity(out * taps);
        let mut sums = vec![0.0f64; taps];
        for i in 0..out {
            let center = start + i as f64 * scale + phase;
            let low = (center - radius).ceil() as i64;
            let high = (center + radius).floor() as i64;
            let begin = low.clamp(0, (len - taps) as i64);
            sums.fill(0.0);
            for source in low..=high {
                let weight = (1.0 - (source as f64 - center).abs() / radius).max(0.0);
                let at = source.clamp(0, len as i64 - 1) - begin;
                // Inside by construction; the clamp only guards against rounding of `center`.
                sums[at.clamp(0, taps as i64 - 1) as usize] += weight;
            }
            first.push(begin as usize);
            push_normalized(&mut weights, &sums);
        }
        Self {
            first,
            weights,
            taps,
        }
    }

    fn len(&self) -> usize {
        self.first.len()
    }

    fn weights(&self, index: usize) -> &[u16] {
        &self.weights[index * self.taps..][..self.taps]
    }
}

/// Appends the weights in fixed point, with the rounding error put on the largest one so that a flat
/// color stays exactly what it was.
fn push_normalized(out: &mut Vec<u16>, weights: &[f64]) {
    const ONE: i32 = 1 << WEIGHT_BITS;
    let total: f64 = weights.iter().sum();
    let from = out.len();
    out.extend(
        weights
            .iter()
            .map(|weight| (weight / total * f64::from(ONE)).round() as u16),
    );
    let group = &mut out[from..];
    let error = ONE - group.iter().map(|weight| i32::from(*weight)).sum::<i32>();
    if let Some(largest) = group.iter_mut().max() {
        *largest = (i32::from(*largest) + error) as u16;
    }
}

/// Buffers reused between frames.
#[derive(Debug, Default)]
pub(crate) struct Work {
    /// Horizontally scaled rows, `taps` of them, indexed by source row modulo `taps`.
    rows: Vec<u16>,
    /// Which source row each of them holds.
    held: Vec<Option<usize>>,
    sums: Vec<u32>,
}

/// Scales the output rows `rows` of one plane with `C` interleaved channels. `out` begins at the first
/// pixel of the first of them. Any split of a plane into such bands gives the same result.
pub(crate) fn scale_plane<const C: usize>(
    source: &[u8],
    stride: usize,
    (x, y): (&Axis, &Axis),
    rows: Range<usize>,
    out: &mut [u8],
    out_stride: usize,
    work: &mut Work,
) {
    let row_len = x.len() * C;
    work.rows.resize(row_len * y.taps, 0);
    work.held.clear();
    work.held.resize(y.taps, None);
    for (index, out) in rows.zip(out.chunks_mut(out_stride)) {
        work.sums.clear();
        work.sums.resize(row_len, 1 << (FINAL_SHIFT - 1));
        for (tap, weight) in y.weights(index).iter().enumerate() {
            if *weight == 0 {
                continue;
            }
            let row = y.first[index] + tap;
            let slot = row % y.taps;
            let held = &mut work.rows[slot * row_len..][..row_len];
            if work.held[slot] != Some(row) {
                scale_row::<C>(&source[row * stride..], x, held);
                work.held[slot] = Some(row);
            }
            let weight = u32::from(*weight);
            for (sum, value) in work.sums.iter_mut().zip(held.iter()) {
                *sum += u32::from(*value) * weight;
            }
        }
        for (out, sum) in out.iter_mut().zip(&work.sums) {
            *out = (sum >> FINAL_SHIFT) as u8;
        }
    }
}

fn scale_row<const C: usize>(source: &[u8], x: &Axis, out: &mut [u16]) {
    // With a constant number the compiler unrolls the sums. That takes a fifth to a third off the
    // whole conversion for the most common ratios, up to three times smaller.
    match x.taps {
        3 => scale_row_with::<C, 3>(source, x, out),
        4 => scale_row_with::<C, 4>(source, x, out),
        5 => scale_row_with::<C, 5>(source, x, out),
        6 => scale_row_with::<C, 6>(source, x, out),
        7 => scale_row_with::<C, 7>(source, x, out),
        _ => {
            let groups = x.weights.chunks_exact(x.taps);
            let out = out.as_chunks_mut::<C>().0.iter_mut();
            for ((first, weights), out) in x.first.iter().zip(groups).zip(out) {
                let pixels = source[first * C..][..weights.len() * C].as_chunks::<C>().0;
                *out = weigh(pixels, weights);
            }
        }
    }
}

fn scale_row_with<const C: usize, const TAPS: usize>(source: &[u8], x: &Axis, out: &mut [u16]) {
    let groups = x.weights.as_chunks::<TAPS>().0;
    let source = source.as_chunks::<C>().0;
    let out = out.as_chunks_mut::<C>().0.iter_mut();
    for ((first, weights), out) in x.first.iter().zip(groups).zip(out) {
        if let Some(pixels) = source[*first..].first_chunk::<TAPS>() {
            *out = weigh(pixels, weights);
        }
    }
}

#[inline(always)]
fn weigh<const C: usize>(pixels: &[[u8; C]], weights: &[u16]) -> [u16; C] {
    let mut sums = [1u32 << (ROW_SHIFT - 1); C];
    for (pixel, weight) in pixels.iter().zip(weights) {
        for (sum, value) in sums.iter_mut().zip(pixel) {
            *sum += u32::from(*value) * u32::from(*weight);
        }
    }
    sums.map(|sum| (sum >> ROW_SHIFT) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale_line(source: &[u8], out: usize) -> Vec<u8> {
        let scale = source.len() as f64 / out as f64;
        let x = Axis::new(source.len(), out, 0.0, scale, Siting::Center);
        let y = Axis::new(1, 1, 0.0, 1.0, Siting::Center);
        let mut line = vec![0; out];
        scale_plane::<1>(
            source,
            source.len(),
            (&x, &y),
            0..1,
            &mut line,
            out,
            &mut Work::default(),
        );
        line
    }

    #[test]
    fn weights_add_up_to_one() {
        for (len, out) in [(1920, 1280), (1280, 1920), (3, 1000), (1000, 3), (1, 7)] {
            let axis = Axis::new(len, out, 0.0, len as f64 / out as f64, Siting::Center);
            for i in 0..out {
                let sum: u32 = axis.weights(i).iter().map(|w| u32::from(*w)).sum();
                assert_eq!(sum, 1 << WEIGHT_BITS, "{len} to {out}, sample {i}");
                assert!(axis.first[i] + axis.taps <= len);
            }
        }
    }

    #[test]
    fn the_same_size_is_a_copy() {
        let line: Vec<u8> = (0..=255).collect();
        assert_eq!(scale_line(&line, 256), line);
    }

    #[test]
    fn enlarging_is_bilinear() {
        // Output centers fall on -0.25, 0.25, 0.75 and 1.25 of the source.
        assert_eq!(scale_line(&[0, 100], 4), [0, 25, 75, 100]);
        // Every third output sample falls on a source sample.
        assert_eq!(
            scale_line(&[0, 90, 30], 9),
            [0, 0, 30, 60, 90, 70, 50, 30, 30]
        );
    }

    #[test]
    fn shrinking_averages_what_it_covers() {
        // Radius 2 around 2.5 weighs samples 1..=4 as 1, 3, 3, 1 eighths.
        assert_eq!(scale_line(&[0, 0, 80, 160, 240, 0], 3)[1], 120);
        // Alternating pixels become an even gray instead of one of the two.
        let stripes: Vec<u8> = (0..64).map(|i| if i % 2 == 0 { 0 } else { 200 }).collect();
        for value in &scale_line(&stripes, 32)[1..31] {
            assert_eq!(*value, 100);
        }
    }

    #[test]
    fn left_sited_chroma_stays_on_its_pixels() {
        // Halving 8 luma pixels to 4: chroma output 0 sits on luma output 0, which covers source
        // pixels 0 and 1, whose middle is a quarter of a chroma sample right of chroma sample 0.
        let axis = Axis::new(4, 2, 0.0, 2.0, Siting::Left);
        let center: f64 = (0..axis.taps)
            .map(|tap| (axis.first[1] + tap) as f64 * f64::from(axis.weights(1)[tap]))
            .sum::<f64>()
            / f64::from(1 << WEIGHT_BITS);
        assert!((center - 2.25).abs() < 0.15, "{center}");
    }

    #[test]
    fn channels_and_padding_are_kept_apart() {
        // Two rows of two 2-channel pixels, one byte of padding per row, doubled in both directions.
        let source = [0, 200, 100, 0, 9, 0, 200, 100, 0, 9];
        let axis = Axis::new(2, 4, 0.0, 0.5, Siting::Center);
        let mut out = vec![7; 4 * 9];
        scale_plane::<2>(
            &source,
            5,
            (&axis, &axis),
            0..4,
            &mut out,
            9,
            &mut Work::default(),
        );
        for row in out.chunks(9) {
            assert_eq!(row, [0, 200, 25, 150, 75, 50, 100, 0, 7]);
        }
    }
}
