//! Scaling, flipping and turning BGRA pictures.
//!
//! A separable triangle filter: bilinear when enlarging, and widened to cover every source pixel
//! when shrinking, so that text in a shrunken window neither shimmers nor loses strokes. Crop, flip
//! and clipping are part of the coefficient tables and cost nothing extra.

use super::{Purpose, parallel_bands};
use std::ops::Range;

/// Weights are fixed-point numbers with this many fractional bits.
const BITS: u32 = 14;
const ONE: i32 = 1 << BITS;
const HALF: i32 = ONE / 2;
/// Up to this many taps, 8-bit weights are exact enough, and their products fit in 16 bits, which
/// makes shrinking 4K to 1080p twice as fast.
const SHORT: usize = 8;

/// How one dimension of the source maps to the destination.
#[derive(Debug, Clone, Copy)]
pub(super) struct Span {
    /// Where the visible part of the source begins, in source pixels.
    pub from: f64,
    /// Its length.
    pub len: f64,
    /// The length of the whole source.
    pub source: usize,
    /// The length this part is scaled to.
    pub dest: usize,
    /// Whether to mirror it.
    pub flip: bool,
}

/// The coefficients for some of the destination pixels of a [`Span`].
pub(super) struct Axis {
    /// The first source pixel of each destination pixel.
    starts: Vec<usize>,
    /// `taps` weights for each destination pixel, which add up to [`ONE`].
    weights: Vec<i32>,
    /// The same with 8 fractional bits, if there are at most [`SHORT`] taps.
    short: Vec<u16>,
    taps: usize,
    /// The first source pixel, if every destination pixel is one source pixel and in order.
    copy: Option<usize>,
}

impl Axis {
    /// The coefficients for the destination pixels `range`.
    pub fn new(span: Span, range: Range<usize>) -> Self {
        let scale = span.len / span.dest as f64;
        let radius = scale.max(1.0);
        // Pixels outside the crop must not bleed in.
        let high = ((span.from + span.len - 1e-6).ceil() as usize).clamp(1, span.source);
        let low = ((span.from + 1e-6).floor().max(0.0) as usize).min(high - 1);
        let taps = ((2.0 * radius).ceil() as usize).min(high - low);

        let mut starts = Vec::with_capacity(range.len());
        let mut weights = vec![0i32; range.len() * taps];
        let mut exact = vec![0f64; taps];
        for (row, dest) in weights.chunks_exact_mut(taps).zip(range) {
            let dest = if span.flip {
                span.dest - 1 - dest
            } else {
                dest
            };
            let center = span.from + (dest as f64 + 0.5) * scale - 0.5;
            // The pixels strictly inside the triangle.
            let first = (center - radius).floor() as i64 + 1;
            let last = (center + radius).ceil() as i64 - 1;
            let start = first.clamp(low as i64, (high - taps) as i64);
            exact.fill(0.0);
            for pixel in first..=last {
                let weight = 1.0 - (pixel as f64 - center).abs() / radius;
                // The outermost pixel stands in for the missing ones beside it.
                let at = pixel.clamp(start, start + taps as i64 - 1) - start;
                exact[at as usize] += weight;
            }
            let sum: f64 = exact.iter().sum();
            for (weight, exact) in row.iter_mut().zip(&exact) {
                *weight = (exact / sum * f64::from(ONE)).round() as i32;
            }
            // Rounding must not make the picture darker or lighter.
            let missing = ONE - row.iter().sum::<i32>();
            if let Some(heaviest) = row.iter_mut().max() {
                *heaviest += missing;
            }
            starts.push(start as usize);
        }
        // The one source pixel of a destination pixel that has no other.
        let mut only = starts
            .iter()
            .zip(weights.chunks_exact(taps))
            .map(|(start, row)| Some(start + row.iter().position(|w| *w == ONE)?));
        let first = only.next().flatten();
        let copy = first.filter(|first| only.zip(first + 1..).all(|(at, want)| at == Some(want)));
        let mut short = Vec::new();
        if taps <= SHORT {
            for row in weights.chunks_exact(taps) {
                // Rounding the running sum keeps the total at exactly 256.
                let (mut sum, mut before) = (0, 0);
                short.extend(row.iter().map(|weight| {
                    sum += weight;
                    let rounded = (sum + 32) >> (BITS - 8);
                    let weight = rounded - before;
                    before = rounded;
                    weight as u16
                }));
            }
        }
        Self {
            copy,
            short,
            starts,
            weights,
            taps,
        }
    }

    pub fn len(&self) -> usize {
        self.starts.len()
    }

    /// The first source pixel, if the destination is a plain copy.
    pub fn copies_from(&self) -> Option<usize> {
        self.copy
    }

    fn taps_of(&self, dest: usize) -> (usize, &[i32]) {
        (
            self.starts[dest],
            &self.weights[dest * self.taps..][..self.taps],
        )
    }
}

/// A borrowed BGRA picture.
#[derive(Clone, Copy)]
pub(super) struct Picture<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub width: usize,
}

impl<'a> Picture<'a> {
    fn row(&self, y: usize) -> &'a [u8] {
        &self.data[y * self.stride..][..self.width * 4]
    }
}

/// Scales `picture` into `out`, which becomes `x.len()` by `y.len()` pixels without padding.
pub(super) fn resize(
    purpose: Purpose,
    picture: Picture<'_>,
    x: &Axis,
    y: &Axis,
    out: &mut Vec<u8>,
) {
    let row_len = x.len() * 4;
    out.resize(row_len * y.len(), 0);
    parallel_bands(purpose, out, row_len, |first_row, band| {
        let mut cache = RowCache::new(picture, x, y.taps);
        for (i, out) in band.chunks_exact_mut(row_len).enumerate() {
            let dest = first_row + i;
            let (start, weights) = y.taps_of(dest);
            if weights[0] == ONE {
                out.copy_from_slice(cache.rows(start, 1)[0]);
                continue;
            }
            let rows = cache.rows(start, weights.len());
            let short = y.short.get(dest * y.taps..).unwrap_or_default();
            match *rows.as_slice() {
                [a, b] => weigh_few([a, b], short, out),
                [a, b, c] => weigh_few([a, b, c], short, out),
                [a, b, c, d] => weigh_few([a, b, c, d], short, out),
                [a, b, c, d, e] => weigh_few([a, b, c, d, e], short, out),
                _ => weigh_rows(&rows, weights, out),
            }
        }
    });
}

/// The horizontally scaled source rows that the last destination row needed.
struct RowCache<'a> {
    picture: Picture<'a>,
    x: &'a Axis,
    /// Row `n` is in slot `n % slots`, so that neighbors never collide.
    slots: Vec<(usize, Vec<u8>)>,
}

impl<'a> RowCache<'a> {
    fn new(picture: Picture<'a>, x: &'a Axis, taps: usize) -> Self {
        let slots = if x.copy.is_some() { 0 } else { taps };
        Self {
            picture,
            x,
            slots: vec![(usize::MAX, Vec::new()); slots],
        }
    }

    fn rows(&mut self, start: usize, count: usize) -> Vec<&[u8]> {
        if let Some(from) = self.x.copy {
            let from = from * 4;
            let len = self.x.len() * 4;
            return (start..start + count)
                .map(|y| &self.picture.row(y)[from..][..len])
                .collect();
        }
        let slots = self.slots.len();
        for y in start..start + count {
            let (held, row) = &mut self.slots[y % slots];
            if *held != y {
                row.resize(self.x.len() * 4, 0);
                scale_row(self.picture.row(y), self.x, row);
                *held = y;
            }
        }
        (start..start + count)
            .map(|y| self.slots[y % slots].1.as_slice())
            .collect()
    }
}

fn scale_row(source: &[u8], axis: &Axis, out: &mut [u8]) {
    let source = source.as_chunks::<4>().0;
    let out = out.as_chunks_mut::<4>().0;
    match axis.taps {
        2 => return scale_few::<2>(source, axis, out),
        3 => return scale_few::<3>(source, axis, out),
        4 => return scale_few::<4>(source, axis, out),
        5 => return scale_few::<5>(source, axis, out),
        6 => return scale_few::<6>(source, axis, out),
        7 => return scale_few::<7>(source, axis, out),
        8 => return scale_few::<8>(source, axis, out),
        _ => {}
    }
    for (dest, out) in out.iter_mut().enumerate() {
        let (start, weights) = axis.taps_of(dest);
        let mut sum = [HALF; 4];
        for (pixel, weight) in source[start..].iter().zip(weights) {
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += i32::from(*value) * weight;
            }
        }
        *out = sum.map(|sum| (sum >> BITS) as u8);
    }
}

/// All four channels are summed at once in the halfwords of one 64-bit number, which cannot
/// overflow into each other as the weights add up to 256.
fn scale_few<const N: usize>(source: &[[u8; 4]], axis: &Axis, out: &mut [[u8; 4]]) {
    let weights = axis.short.as_chunks::<N>().0;
    for ((out, start), weights) in out.iter_mut().zip(&axis.starts).zip(weights) {
        let mut sum = 0x0080_0080_0080_0080;
        for (pixel, weight) in source[*start..][..N].iter().zip(weights) {
            sum += spread(*pixel) * u64::from(*weight);
        }
        *out = gather(sum >> 8);
    }
}

/// The four bytes of a pixel in the four halfwords of a number.
#[inline]
fn spread(pixel: [u8; 4]) -> u64 {
    let v = u64::from(u32::from_le_bytes(pixel));
    let v = (v | v << 16) & 0x0000_FFFF_0000_FFFF;
    (v | v << 8) & 0x00FF_00FF_00FF_00FF
}

/// The reverse of [`spread`]; ignores the upper byte of each halfword.
#[inline]
fn gather(v: u64) -> [u8; 4] {
    let v = v & 0x00FF_00FF_00FF_00FF;
    let v = (v | v >> 8) & 0x0000_FFFF_0000_FFFF;
    ((v | v >> 16) as u32).to_le_bytes()
}

fn weigh_few<const N: usize>(rows: [&[u8]; N], weights: &[u16], out: &mut [u8]) {
    let len = out.len();
    let rows = rows.map(|row| &row[..len]);
    let weights: [u16; N] = std::array::from_fn(|i| weights[i]);
    for (i, out) in out.iter_mut().enumerate() {
        let mut sum = 128u16;
        for (row, weight) in rows.iter().zip(weights) {
            sum += u16::from(row[i]) * weight;
        }
        *out = (sum >> 8) as u8;
    }
}

fn weigh_rows(rows: &[&[u8]], weights: &[i32], out: &mut [u8]) {
    // In pieces that fit in the first-level cache together with their sums.
    const PIECE: usize = 1024;
    let mut sums = [0i32; PIECE];
    for (piece, out) in out.chunks_mut(PIECE).enumerate() {
        let from = piece * PIECE;
        let sums = &mut sums[..out.len()];
        sums.fill(HALF);
        for (row, weight) in rows.iter().zip(weights) {
            for (sum, value) in sums.iter_mut().zip(&row[from..]) {
                *sum += i32::from(*value) * weight;
            }
        }
        for (out, sum) in out.iter_mut().zip(sums) {
            *out = (*sum >> BITS) as u8;
        }
    }
}

/// Swaps rows and columns of a picture `width` pixels wide without padding.
pub(super) fn transpose(purpose: Purpose, source: &[u8], width: usize, out: &mut Vec<u8>) {
    let height = source.len() / 4 / width;
    out.resize(source.len(), 0);
    let source = source.as_chunks::<4>().0;
    parallel_bands(purpose, out, height * 4, |first_row, band| {
        // Small blocks, as every pixel of a column is in another cache line.
        const BLOCK: usize = 16;
        let band = band.as_chunks_mut::<4>().0;
        let rows = band.len() / height;
        for y_block in (0..rows).step_by(BLOCK) {
            for x_block in (0..height).step_by(BLOCK) {
                for y in y_block..(y_block + BLOCK).min(rows) {
                    for x in x_block..(x_block + BLOCK).min(height) {
                        band[y * height + x] = source[x * width + first_row + y];
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(from: f64, len: f64, source: usize, dest: usize, flip: bool) -> Axis {
        let span = Span {
            from,
            len,
            source,
            dest,
            flip,
        };
        Axis::new(span, 0..dest)
    }

    #[test]
    fn weights_add_up_and_stay_inside() {
        for (from, len, source, dest) in [
            (0.0, 100.0, 100, 37),
            (0.0, 100.0, 100, 100),
            (0.0, 3.0, 3, 1000),
            (10.5, 20.25, 50, 33),
            (0.0, 1.0, 1, 7),
            (0.0, 4000.0, 4000, 2),
            (99.2, 0.5, 100, 4),
        ] {
            for flip in [false, true] {
                let axis = span(from, len, source, dest, flip);
                for i in 0..dest {
                    let (start, weights) = axis.taps_of(i);
                    assert_eq!(weights.iter().sum::<i32>(), ONE);
                    assert!(weights.iter().all(|w| (0..=ONE).contains(w)), "{weights:?}");
                    assert!(
                        start + weights.len() <= source,
                        "{from} {len} {source} {dest}"
                    );
                    if axis.taps <= SHORT {
                        let short = &axis.short[i * axis.taps..][..axis.taps];
                        assert_eq!(short.iter().sum::<u16>(), 256);
                    }
                }
            }
        }
    }

    #[test]
    fn same_size_is_a_copy() {
        assert_eq!(span(0.0, 64.0, 64, 64, false).copy, Some(0));
        assert_eq!(span(8.0, 16.0, 64, 16, false).copy, Some(8));
        assert_eq!(span(0.0, 64.0, 64, 64, true).copy, None);
    }

    #[test]
    fn spreads_and_gathers() {
        assert_eq!(gather(spread([1, 2, 254, 255])), [1, 2, 254, 255]);
    }

    #[test]
    fn transposes() {
        let source: Vec<u8> = (0..6).flat_map(|i| [i, 0, 0, 255]).collect();
        let mut out = Vec::new();
        transpose(Purpose::Recording, &source, 3, &mut out);
        let first: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert_eq!(first, [0, 3, 1, 4, 2, 5]);
    }
}
