//! Conversion between BGRA and YUV on several threads, with the formulas of
//! [`VideoFrame::convert_to`], which runs on one.

use super::{Purpose, parallel_bands};
use bytes::Bytes;
use deck_core::media::{PixelFormat, VideoFrame};

/// The pixels as BGRA together with the stride. A BGRA frame is not copied.
pub(super) fn to_bgra(purpose: Purpose, frame: &VideoFrame) -> (Bytes, usize) {
    let width = frame.width() as usize;
    let row_len = width * 4;
    let rows = frame.height() as usize;
    match frame.format() {
        PixelFormat::Bgra8 => (frame.data().clone(), frame.stride()),
        PixelFormat::Rgba8 => {
            let mut out = vec![0; row_len * rows];
            let (data, stride) = (frame.data(), frame.stride());
            parallel_bands(purpose, &mut out, row_len, |first, band| {
                for (i, out) in band.chunks_exact_mut(row_len).enumerate() {
                    let row = &data[(first + i) * stride..][..row_len];
                    let pixels = row.as_chunks::<4>().0.iter();
                    for ([r, g, b, a], out) in pixels.zip(out.as_chunks_mut::<4>().0) {
                        *out = [*b, *g, *r, *a];
                    }
                }
            });
            (out.into(), row_len)
        }
        PixelFormat::Nv12 | PixelFormat::I420 => {
            let mut out = vec![0; row_len * rows];
            let chroma = Chroma::of(frame);
            let luma = frame.plane_data(0).unwrap_or_default();
            parallel_bands(purpose, &mut out, row_len, |first, band| {
                let mut columns = Vec::new();
                for (i, out) in band.chunks_exact_mut(row_len).enumerate() {
                    let y = first + i;
                    let luma = &luma[y * frame.stride()..][..width];
                    chroma.write_row(y, luma, &mut columns, out);
                }
            });
            (out.into(), row_len)
        }
    }
}

/// The chroma planes of a frame.
struct Chroma<'a> {
    u: &'a [u8],
    v: &'a [u8],
    stride: usize,
    /// Bytes between samples: 2 if U and V are interleaved.
    step: usize,
    width: usize,
    rows: usize,
}

impl<'a> Chroma<'a> {
    fn of(frame: &'a VideoFrame) -> Self {
        let first = frame.plane_data(1).unwrap_or_default();
        let (u, v, step) = match frame.plane_data(2) {
            Some(v) => (first, v, 1),
            None => (first, first.get(1..).unwrap_or_default(), 2),
        };
        Self {
            u,
            v,
            stride: frame.plane(1).map_or(0, |plane| plane.stride),
            step,
            width: frame.width().div_ceil(2) as usize,
            rows: frame.height().div_ceil(2) as usize,
        }
    }

    fn write_row(&self, y: usize, luma: &[u8], columns: &mut Vec<[i32; 2]>, out: &mut [u8]) {
        // A chroma row lies between its two pixel rows, so each is a quarter of the way to the next
        // chroma row on its side.
        let near = y / 2;
        let far = if y % 2 == 0 {
            near.saturating_sub(1)
        } else {
            (near + 1).min(self.rows - 1)
        };
        columns.clear();
        let len = (self.width - 1) * self.step + 1;
        let row =
            |plane: &'a [u8], y: usize| plane[y * self.stride..][..len].iter().step_by(self.step);
        columns.extend(
            row(self.u, near)
                .zip(row(self.u, far))
                .zip(row(self.v, near).zip(row(self.v, far)))
                .map(|((un, uf), (vn, vf))| {
                    [
                        3 * i32::from(*un) + i32::from(*uf) - 512,
                        3 * i32::from(*vn) + i32::from(*vf) - 512,
                    ]
                }),
        );
        // The one after the last repeats it.
        if let Some(last) = columns.last().copied() {
            columns.push(last);
        }
        for ((luma, out), pair) in luma
            .chunks(2)
            .zip(out.chunks_mut(8))
            .zip(columns.windows(2))
        {
            let [left, right] = [pair[0], pair[1]];
            let sums = [
                [2 * left[0], 2 * left[1]],
                [left[0] + right[0], left[1] + right[1]],
            ];
            for ((y, [u, v]), out) in luma.iter().zip(sums).zip(out.as_chunks_mut::<4>().0) {
                let y = 76309 * (i32::from(*y) - 16) + (1 << 15);
                let clamp = |value: i32| (value >> 16).clamp(0, 255) as u8;
                *out = [
                    clamp(y + 17305 * u),
                    clamp(y - 1747 * u - 4366 * v),
                    clamp(y + 14686 * v),
                    255,
                ];
            }
        }
    }
}

/// Writes an opaque or premultiplied BGRA frame as NV12 with even sides, repeating the last column
/// or row of an odd one.
pub(crate) fn bgra_to_nv12(purpose: Purpose, frame: &VideoFrame, out: &mut Vec<u8>) {
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    let (stride, out_height) = (width.next_multiple_of(2), height.next_multiple_of(2));
    out.resize(stride * out_height * 3 / 2, 0);
    let data = frame.data();
    let row = |y: usize| {
        let row = &data[y.min(height - 1) * frame.stride()..][..width * 4];
        row.as_chunks::<4>().0
    };
    let (luma, chroma) = out.split_at_mut(stride * out_height);
    parallel_bands(purpose, luma, stride, |first, band| {
        for (i, out) in band.chunks_exact_mut(stride).enumerate() {
            let row = row(first + i);
            for ([b, g, r, _], y) in row.iter().zip(out.iter_mut()) {
                let sum = 11966 * u32::from(*r) + 40254 * u32::from(*g) + 4064 * u32::from(*b);
                *y = ((sum + (16 << 16) + (1 << 15)) >> 16) as u8;
            }
            if width < stride {
                out[width] = out[width - 1];
            }
        }
    });
    parallel_bands(purpose, chroma, stride, |first, band| {
        // The sums of two rows, with one column more on each side.
        let mut sums = vec![[0i32; 4]; stride + 2];
        for (i, out) in band.chunks_exact_mut(stride).enumerate() {
            let (top, bottom) = (row((first + i) * 2), row((first + i) * 2 + 1));
            for ((sum, a), b) in sums[1..].iter_mut().zip(top).zip(bottom) {
                *sum = std::array::from_fn(|c| i32::from(a[c]) + i32::from(b[c]));
            }
            if width < stride {
                sums[stride] = sums[stride - 1];
            }
            sums[0] = sums[1];
            sums[stride + 1] = sums[stride];
            // Chroma sits on the even columns: weigh the neighbors 1-2-1.
            for (x, out) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let [left, center, right] = [sums[x * 2], sums[x * 2 + 1], sums[x * 2 + 2]];
                let [b, g, r, _] = std::array::from_fn(|c| left[c] + 2 * center[c] + right[c]);
                const OFFSET: i32 = (128 << 19) + (1 << 18);
                *out = [
                    ((-6596 * r - 22189 * g + 28785 * b + OFFSET) >> 19) as u8,
                    ((28785 * r - 26145 * g - 2640 * b + OFFSET) >> 19) as u8,
                ];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn noise(width: u32, height: u32) -> VideoFrame {
        let mut seed = 7u32;
        let data: Vec<u8> = (0..width * height * 4)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i % 4 == 3 { 255 } else { (seed >> 24) as u8 }
            })
            .collect();
        VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO).unwrap()
    }

    #[test]
    fn same_as_the_core_conversion() {
        for (width, height) in [(64, 70), (33, 41), (1, 1), (2, 1)] {
            let frame = noise(width, height);
            if width % 2 == 0 && height % 2 == 0 {
                let mut nv12 = Vec::new();
                bgra_to_nv12(Purpose::Recording, &frame, &mut nv12);
                let core = frame.convert_to(PixelFormat::Nv12).unwrap();
                assert!(nv12 == *core.data(), "{width}x{height}");
            }
            for format in [PixelFormat::Nv12, PixelFormat::I420, PixelFormat::Rgba8] {
                let other = frame.convert_to(format).unwrap();
                let (ours, stride) = to_bgra(Purpose::Recording, &other);
                let core = other.convert_to(PixelFormat::Bgra8).unwrap();
                assert_eq!(stride, width as usize * 4);
                assert!(ours == core.data(), "{width}x{height} {format:?}");
            }
        }
    }

    #[test]
    fn odd_sizes_become_even() {
        let frame = VideoFrame::packed(3, 3, PixelFormat::Bgra8, vec![255; 36], Duration::ZERO);
        let mut out = Vec::new();
        bgra_to_nv12(Purpose::Recording, &frame.unwrap(), &mut out);
        assert_eq!(out.len(), 4 * 4 * 3 / 2);
        assert!(out[..16].iter().all(|y| *y == 235));
        assert!(out[16..].iter().all(|c| *c == 128));
    }
}
