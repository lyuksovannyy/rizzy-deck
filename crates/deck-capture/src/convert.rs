//! Pixel conversion: whatever a backend delivers, with any stride, crop and orientation, becomes
//! packed BGRA with premultiplied alpha.

use crate::error::CaptureError;
use crate::source::Size;
use deck_core::media::{MediaError, fill_alpha};

/// A rectangle inside a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Crop {
    pub x: u32,
    pub y: u32,
    pub size: Size,
}

/// How bytes become colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // No OS uses all of them.
pub(crate) enum Layout {
    /// Alpha is premultiplied.
    Bgra,
    /// The fourth byte means nothing.
    Bgrx,
    /// Alpha is premultiplied.
    Rgba,
    Rgbx,
    /// Alpha first and premultiplied.
    Argb,
    Xrgb,
    Abgr,
    Xbgr,
    Bgr,
    Rgb,
    Gray,
    Yuyv(YuvColor),
    Uyvy(YuvColor),
    Nv12(YuvColor),
    I420(YuvColor),
}

impl Layout {
    /// Bytes per row of a picture without padding.
    pub(crate) fn min_stride(self, width: u32) -> usize {
        let width = width as usize;
        match self {
            Self::Bgr | Self::Rgb => width * 3,
            Self::Gray | Self::I420(_) => width,
            Self::Nv12(_) => width.next_multiple_of(2),
            Self::Yuyv(_) | Self::Uyvy(_) => width.next_multiple_of(2) * 2,
            _ => width * 4,
        }
    }
}

/// Which YCbCr a camera means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct YuvColor {
    /// BT.709 coefficients instead of BT.601.
    pub bt709: bool,
    /// 0..=255 instead of 16..=235.
    pub full_range: bool,
}

impl YuvColor {
    /// What webcams send unless they say otherwise.
    #[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
    pub(crate) const CAMERA: Self = Self {
        bt709: false,
        full_range: false,
    };
}

/// Pixels as a backend has them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawImage<'a> {
    pub data: &'a [u8],
    pub size: Size,
    /// Bytes from one row to the next in memory.
    pub stride: usize,
    pub layout: Layout,
    /// The first row in memory is the lowest of the picture.
    pub bottom_up: bool,
    /// Where the chroma of NV12 (one offset) and I420 (two) starts, if not right after luma.
    pub chroma: Option<[usize; 2]>,
}

impl<'a> RawImage<'a> {
    /// A picture without padding.
    pub(crate) fn packed(data: &'a [u8], size: Size, layout: Layout) -> Self {
        Self::with_stride(data, size, layout.min_stride(size.width), layout)
    }

    pub(crate) fn with_stride(data: &'a [u8], size: Size, stride: usize, layout: Layout) -> Self {
        Self {
            data,
            size,
            stride,
            layout,
            bottom_up: false,
            chroma: None,
        }
    }

    /// One row of a plane, or an error if the buffer ends before it does.
    fn row(
        &self,
        offset: usize,
        stride: usize,
        y: usize,
        len: usize,
    ) -> Result<&'a [u8], MediaError> {
        let end = y
            .checked_mul(stride)
            .and_then(|start| start.checked_add(offset)?.checked_add(len))
            .unwrap_or(usize::MAX);
        end.checked_sub(len)
            .and_then(|start| self.data.get(start..end))
            .ok_or(MediaError::ShortBuffer {
                len: self.data.len(),
                min: end,
            })
    }
}

/// Converts `image`, or its `crop` part, into `out`, whose old contents are overwritten. Returns
/// the size of the result.
pub(crate) fn to_bgra(
    image: &RawImage<'_>,
    crop: Option<Crop>,
    out: &mut Vec<u8>,
) -> Result<Size, CaptureError> {
    let Size { width, height } = image.size;
    let min = image.layout.min_stride(width);
    if image.stride < min {
        return Err(MediaError::BadStride {
            stride: image.stride,
            min,
        }
        .into());
    }
    // Part of a crop outside the picture is ignored, and so is one that is all outside: it
    // describes some earlier size.
    let crop = crop
        .filter(|crop| crop.x < width && crop.y < height && crop.size.pixels() > 0)
        .map_or(
            Crop {
                x: 0,
                y: 0,
                size: image.size,
            },
            |crop| Crop {
                size: Size::new(
                    crop.size.width.min(width - crop.x),
                    crop.size.height.min(height - crop.y),
                ),
                ..crop
            },
        );
    let out_stride = crop.size.width as usize * 4;
    let len = crop.size.pixels().saturating_mul(4);
    if len == 0 || len > isize::MAX as u64 / 4 {
        return Err(MediaError::BadSize { width, height }.into());
    }
    // Every byte is written below, so what is left from the last frame needs no clearing.
    out.resize(len as usize, 0);
    let (x, columns) = (crop.x as usize, crop.size.width as usize);
    for (index, target) in out.chunks_exact_mut(out_stride).enumerate() {
        let mut y = crop.y as usize + index;
        if image.bottom_up {
            y = height as usize - 1 - y;
        }
        convert_row(image, y, x, columns, target)?;
    }
    Ok(crop.size)
}

fn convert_row(
    image: &RawImage<'_>,
    y: usize,
    x: usize,
    columns: usize,
    out: &mut [u8],
) -> Result<(), MediaError> {
    let stride = image.stride;
    let min = image.layout.min_stride(image.size.width);
    let row = image.row(0, stride, y, min)?;
    let pixels = out.as_chunks_mut::<4>().0;
    let four = || row[x * 4..(x + columns) * 4].as_chunks::<4>().0;
    let three = || row[x * 3..(x + columns) * 3].as_chunks::<3>().0;
    match image.layout {
        Layout::Bgra | Layout::Bgrx => {
            out.copy_from_slice(&row[x * 4..(x + columns) * 4]);
            if image.layout == Layout::Bgrx {
                fill_alpha(out);
            }
        }
        Layout::Rgba => map(pixels, four(), |[r, g, b, a]| [b, g, r, a]),
        Layout::Rgbx => map(pixels, four(), |[r, g, b, _]| [b, g, r, 255]),
        Layout::Argb => map(pixels, four(), |[a, r, g, b]| [b, g, r, a]),
        Layout::Xrgb => map(pixels, four(), |[_, r, g, b]| [b, g, r, 255]),
        Layout::Abgr => map(pixels, four(), |[a, b, g, r]| [b, g, r, a]),
        Layout::Xbgr => map(pixels, four(), |[_, b, g, r]| [b, g, r, 255]),
        Layout::Bgr => map(pixels, three(), |[b, g, r]| [b, g, r, 255]),
        Layout::Rgb => map(pixels, three(), |[r, g, b]| [b, g, r, 255]),
        Layout::Gray => {
            for (out, gray) in pixels.iter_mut().zip(&row[x..x + columns]) {
                *out = [*gray, *gray, *gray, 255];
            }
        }
        Layout::Yuyv(color) => {
            let color = YuvMath::new(color);
            for (out, x) in pixels.iter_mut().zip(x..) {
                let pair = x / 2 * 4;
                *out = color.bgra(row[x * 2], row[pair + 1], row[pair + 3]);
            }
        }
        Layout::Uyvy(color) => {
            let color = YuvMath::new(color);
            for (out, x) in pixels.iter_mut().zip(x..) {
                let pair = x / 2 * 4;
                *out = color.bgra(row[x * 2 + 1], row[pair], row[pair + 2]);
            }
        }
        Layout::Nv12(color) => {
            let color = YuvMath::new(color);
            let offset = image
                .chroma
                .map_or(stride * image.size.height as usize, |c| c[0]);
            let chroma = image.row(offset, stride, y / 2, min)?;
            for (out, x) in pixels.iter_mut().zip(x..) {
                let pair = x / 2 * 2;
                *out = color.bgra(row[x], chroma[pair], chroma[pair + 1]);
            }
        }
        Layout::I420(color) => {
            let color = YuvMath::new(color);
            let rows = image.size.height.div_ceil(2) as usize;
            let half = stride.div_ceil(2);
            let [u, v] = image.chroma.unwrap_or_else(|| {
                let u = stride * image.size.height as usize;
                [u, u + half * rows]
            });
            let len = min.div_ceil(2);
            let (u, v) = (
                image.row(u, half, y / 2, len)?,
                image.row(v, half, y / 2, len)?,
            );
            for (out, x) in pixels.iter_mut().zip(x..) {
                *out = color.bgra(row[x], u[x / 2], v[x / 2]);
            }
        }
    }
    Ok(())
}

#[inline(always)]
fn map<const N: usize>(out: &mut [[u8; 4]], row: &[[u8; N]], f: impl Fn([u8; N]) -> [u8; 4]) {
    for (out, pixel) in out.iter_mut().zip(row) {
        *out = f(*pixel);
    }
}

/// YCbCr to RGB in 16.16 fixed point.
#[derive(Clone, Copy)]
struct YuvMath {
    offset: i32,
    y: i32,
    v_r: i32,
    u_g: i32,
    v_g: i32,
    u_b: i32,
}

impl YuvMath {
    fn new(color: YuvColor) -> Self {
        let (kr, kb) = if color.bt709 {
            (0.2126, 0.0722)
        } else {
            (0.299, 0.114)
        };
        let kg = 1.0 - kr - kb;
        let (luma, chroma) = if color.full_range {
            (1.0, 1.0)
        } else {
            (255.0 / 219.0, 255.0 / 224.0)
        };
        let fixed = |value: f64| (value * 65536.0).round() as i32;
        Self {
            offset: if color.full_range { 0 } else { 16 },
            y: fixed(luma),
            v_r: fixed(2.0 * (1.0 - kr) * chroma),
            u_g: fixed(2.0 * (1.0 - kb) * kb / kg * chroma),
            v_g: fixed(2.0 * (1.0 - kr) * kr / kg * chroma),
            u_b: fixed(2.0 * (1.0 - kb) * chroma),
        }
    }

    #[inline(always)]
    fn bgra(self, y: u8, u: u8, v: u8) -> [u8; 4] {
        let y = (i32::from(y) - self.offset) * self.y + 32768;
        let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
        let byte = |value: i32| (value >> 16).clamp(0, 255) as u8;
        [
            byte(y + u * self.u_b),
            byte(y - u * self.u_g - v * self.v_g),
            byte(y + v * self.v_r),
            255,
        ]
    }
}

/// Scales packed BGRA down by averaging the area each new pixel covers. Correct for premultiplied
/// alpha. `to` must not be larger than `from` in either direction.
pub(crate) fn shrink(pixels: &[u8], from: Size, to: Size, out: &mut Vec<u8>) {
    let (from_width, to_width) = (from.width as usize, to.width as usize);
    let row_len = from_width * 4;
    let columns = Spans::new(from.width, to.width);
    let rows = Spans::new(from.height, to.height);
    let mut sums = vec![0f32; row_len];
    out.resize(to_width * 4 * to.height as usize, 0);
    for (y, target) in out.chunks_exact_mut(to_width * 4).enumerate() {
        sums.fill(0.0);
        for (row, weight) in rows.of(y) {
            let row = &pixels[row * row_len..][..row_len];
            for (sum, value) in sums.iter_mut().zip(row) {
                *sum += f32::from(*value) * weight;
            }
        }
        let sums = sums.as_chunks::<4>().0;
        for (x, pixel) in target.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let mut total = [0.5f32; 4];
            for (column, weight) in columns.of(x) {
                for (total, value) in total.iter_mut().zip(&sums[column]) {
                    *total += value * weight;
                }
            }
            *pixel = total.map(|value| value as u8);
        }
    }
}

/// Which old rows or columns make up a new one, with weights that sum up to 1.
struct Spans {
    scale: f64,
    len: usize,
}

impl Spans {
    fn new(from: u32, to: u32) -> Self {
        Self {
            scale: f64::from(from) / f64::from(to),
            len: from as usize,
        }
    }

    fn of(&self, index: usize) -> impl Iterator<Item = (usize, f32)> {
        let start = index as f64 * self.scale;
        let end = start + self.scale;
        let scale = self.scale;
        // Rounding may put the end a hair past the last pixel.
        (start as usize..(end.ceil() as usize).min(self.len)).map(move |i| {
            let covered = end.min((i + 1) as f64) - start.max(i as f64);
            (i, (covered.max(0.0) / scale) as f32)
        })
    }
}

/// A quarter turn and a reflection, as `wl_output` and PipeWire define them: what was applied to
/// the picture and has to be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
pub(crate) struct Orientation {
    /// Counter-clockwise quarter turns, 0 to 3.
    pub quarter_turns: u8,
    /// Mirrored left to right before turning.
    pub flipped: bool,
}

impl Orientation {
    /// Reorders packed BGRA so that the picture is upright; returns its size.
    pub(crate) fn undo(self, pixels: &mut Vec<u8>, size: Size) -> Size {
        if self == Self::default() {
            return size;
        }
        let (w, h) = (size.width as usize, size.height as usize);
        let turned = self.quarter_turns % 2 == 1;
        let (out_w, out_h) = if turned { (h, w) } else { (w, h) };
        let source = pixels.as_chunks::<4>().0;
        let mut out = Vec::with_capacity(pixels.len());
        for y in 0..out_h {
            for x in 0..out_w {
                // The upright pixel (x, y) sits here in the turned picture.
                let x = if self.flipped { out_w - 1 - x } else { x };
                let (sx, sy) = match self.quarter_turns % 4 {
                    0 => (x, y),
                    1 => (y, h - 1 - x),
                    2 => (w - 1 - x, h - 1 - y),
                    _ => (w - 1 - y, x),
                };
                out.extend_from_slice(&source[sy * w + sx]);
            }
        }
        *pixels = out;
        Size::new(out_w as u32, out_h as u32)
    }
}

/// A mouse pointer to draw over a picture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
pub(crate) struct CursorImage {
    /// Packed BGRA, premultiplied.
    pub pixels: Vec<u8>,
    pub size: Size,
    /// The point of the image that is at the pointer's position.
    pub hotspot: (i32, i32),
}

#[cfg_attr(not(all(target_os = "linux", feature = "pipewire")), allow(dead_code))]
impl CursorImage {
    /// Draws the pointer with its hotspot at `position` of the packed BGRA picture `target`.
    pub(crate) fn draw(&self, target: &mut [u8], size: Size, position: (i32, i32)) {
        let left = i64::from(position.0) - i64::from(self.hotspot.0);
        let top = i64::from(position.1) - i64::from(self.hotspot.1);
        let (width, own_width) = (i64::from(size.width), self.size.width as usize);
        if own_width == 0 {
            return;
        }
        let visible = |start: i64, len: u32, limit: u32| {
            let from = (-start).clamp(0, i64::from(len));
            let to = (i64::from(limit) - start).clamp(from, i64::from(len));
            from as usize..to as usize
        };
        let columns = visible(left, self.size.width, size.width);
        if columns.is_empty() {
            return;
        }
        for y in visible(top, self.size.height, size.height) {
            let start = ((top + y as i64) * width + left + columns.start as i64) as usize * 4;
            let row = &mut target[start..start + columns.len() * 4];
            let own = &self.pixels[(y * own_width + columns.start) * 4..][..columns.len() * 4];
            for (under, over) in row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(own.as_chunks::<4>().0)
            {
                let rest = 255 - u16::from(over[3]);
                for (under, over) in under.iter_mut().zip(over) {
                    let below = (u16::from(*under) * rest + 127) / 255;
                    *under = (below + u16::from(*over)).min(255) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PADDING: u8 = 0xEE;

    /// Rows of `rows` with `padding` extra bytes each, except that the last one has none, which is
    /// how some APIs hand out buffers.
    fn strided(rows: &[Vec<u8>], padding: usize) -> (Vec<u8>, usize) {
        let mut data = Vec::new();
        for row in rows {
            data.extend(row);
            data.extend(std::iter::repeat_n(PADDING, padding));
        }
        data.truncate(data.len() - padding);
        (data, rows[0].len() + padding)
    }

    fn convert(image: &RawImage<'_>, crop: Option<Crop>) -> (Size, Vec<u8>) {
        let mut out = vec![0xAA; 7];
        let size = to_bgra(image, crop, &mut out).unwrap();
        (size, out)
    }

    #[test]
    fn stride_padding_never_reaches_the_frame() {
        let rows = [
            vec![1, 2, 3, 0, 4, 5, 6, 0],
            vec![7, 8, 9, 0, 10, 11, 12, 0],
        ];
        for padding in [0, 1, 4, 24] {
            let (data, stride) = strided(&rows, padding);
            let image = RawImage::with_stride(&data, Size::new(2, 2), stride, Layout::Bgrx);
            assert_eq!(
                convert(&image, None),
                (
                    Size::new(2, 2),
                    vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
                )
            );
        }
    }

    #[test]
    fn bottom_up_pictures_are_turned() {
        let data = [1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255];
        let mut image = RawImage::packed(&data, Size::new(1, 3), Layout::Bgra);
        image.bottom_up = true;
        let (_, all) = convert(&image, None);
        assert_eq!([all[0], all[4], all[8]], [3, 2, 1]);
        let crop = Crop {
            x: 0,
            y: 2,
            size: Size::new(1, 1),
        };
        assert_eq!(convert(&image, Some(crop)).1[0], 1);
    }

    #[test]
    fn every_byte_order_gives_the_same_colors() {
        let (r, g, b, a) = (10, 20, 30, 200);
        for (layout, pixel, alpha) in [
            (Layout::Bgra, vec![b, g, r, a], a),
            (Layout::Bgrx, vec![b, g, r, 0], 255),
            (Layout::Rgba, vec![r, g, b, a], a),
            (Layout::Rgbx, vec![r, g, b, 0], 255),
            (Layout::Argb, vec![a, r, g, b], a),
            (Layout::Xrgb, vec![0, r, g, b], 255),
            (Layout::Abgr, vec![a, b, g, r], a),
            (Layout::Xbgr, vec![0, b, g, r], 255),
            (Layout::Bgr, vec![b, g, r], 255),
            (Layout::Rgb, vec![r, g, b], 255),
        ] {
            let data = pixel.repeat(6);
            let image = RawImage::packed(&data, Size::new(3, 2), layout);
            let (size, out) = convert(&image, None);
            assert_eq!(size, Size::new(3, 2));
            assert_eq!(out, [b, g, r, alpha].repeat(6), "{layout:?}");
        }
    }

    #[test]
    fn crops_are_cut_out_and_clamped() {
        // Blue is the column, green the row.
        let rows: Vec<Vec<u8>> = (0..4u8)
            .map(|y| (0..5u8).flat_map(|x| [x, y, 0, 255]).collect())
            .collect();
        let (data, stride) = strided(&rows, 12);
        let image = RawImage::with_stride(&data, Size::new(5, 4), stride, Layout::Bgra);
        let crop = |x, y, w, h| {
            Some(Crop {
                x,
                y,
                size: Size::new(w, h),
            })
        };
        let (size, out) = convert(&image, crop(3, 1, 2, 2));
        assert_eq!(size, Size::new(2, 2));
        let corners: Vec<_> = out.chunks(4).map(|p| (p[0], p[1])).collect();
        assert_eq!(corners, [(3, 1), (4, 1), (3, 2), (4, 2)]);
        assert_eq!(convert(&image, crop(3, 3, 100, 100)).0, Size::new(2, 1));
        // Meaningless crops leave the picture whole.
        for nothing in [crop(9, 0, 1, 1), crop(0, 0, 0, 0)] {
            assert_eq!(convert(&image, nothing).0, Size::new(5, 4));
        }
    }

    #[test]
    fn short_and_impossible_buffers_are_errors() {
        let data = [0; 15];
        let mut out = Vec::new();
        let short = RawImage::packed(&data, Size::new(2, 2), Layout::Bgra);
        assert_eq!(
            to_bgra(&short, None, &mut out),
            Err(MediaError::ShortBuffer { len: 15, min: 16 }.into())
        );
        let narrow = RawImage::with_stride(&data, Size::new(2, 1), 7, Layout::Bgra);
        assert!(to_bgra(&narrow, None, &mut out).is_err());
        let empty = RawImage::packed(&data, Size::new(0, 2), Layout::Bgra);
        assert!(to_bgra(&empty, None, &mut out).is_err());
        let huge = RawImage::with_stride(&data, Size::new(1, 3), usize::MAX / 2, Layout::Bgra);
        assert!(to_bgra(&huge, None, &mut out).is_err());
        let luma_only = RawImage::packed(&data, Size::new(5, 3), Layout::I420(YuvColor::CAMERA));
        assert!(to_bgra(&luma_only, None, &mut out).is_err());
    }

    fn close(a: &[u8], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
    }

    #[test]
    fn yuv_reference_colors() {
        // BT.601 limited range red, green, blue, white, black.
        for ((y, u, v), bgra) in [
            ((81, 90, 240), [0, 0, 255, 255]),
            ((145, 54, 34), [0, 255, 0, 255]),
            ((41, 240, 110), [255, 0, 0, 255]),
            ((235, 128, 128), [255, 255, 255, 255]),
            ((16, 128, 128), [0, 0, 0, 255]),
        ] {
            let color = YuvColor::CAMERA;
            let size = Size::new(2, 2);
            for (layout, data) in [
                (Layout::Yuyv(color), [y, u, y, v].repeat(2)),
                (Layout::Uyvy(color), [u, y, v, y].repeat(2)),
                (Layout::Nv12(color), vec![y, y, y, y, u, v]),
                (Layout::I420(color), vec![y, y, y, y, u, v]),
            ] {
                let (_, out) = convert(&RawImage::packed(&data, size, layout), None);
                assert!(
                    out.chunks(4).all(|pixel| close(pixel, bgra)),
                    "{layout:?}: {out:?} is not {bgra:?}"
                );
            }
        }
        // Red in BT.709 full range.
        let color = YuvColor {
            bt709: true,
            full_range: true,
        };
        let data = [54, 99, 54, 255];
        let (_, out) = convert(
            &RawImage::packed(&data, Size::new(2, 1), Layout::Yuyv(color)),
            None,
        );
        assert!(close(&out[..4], [0, 0, 255, 255]), "{out:?}");
    }

    #[test]
    fn yuv_with_odd_sizes_strides_and_crops() {
        // 3x3, luma 16 + column, neutral chroma except for the right pair.
        let color = YuvColor::CAMERA;
        let luma: Vec<Vec<u8>> = (0..3).map(|_| vec![100, 110, 120, 0]).collect();
        let (mut data, stride) = strided(&luma, 4);
        data.extend([PADDING; 4]);
        let chroma = data.len();
        for _ in 0..2 {
            data.extend([128, 128, 90, 240, PADDING, PADDING, PADDING, PADDING]);
        }
        let mut image = RawImage::with_stride(&data, Size::new(3, 3), stride, Layout::Nv12(color));
        image.chroma = Some([chroma, 0]);
        let (_, whole) = convert(&image, None);
        // Left pixels are gray, the right one is reddish.
        assert_eq!(whole[0], whole[2]);
        assert!(whole[10] > whole[8] + 100);
        let right = Crop {
            x: 2,
            y: 1,
            size: Size::new(1, 2),
        };
        assert_eq!(convert(&image, Some(right)).1, [&whole[8..12]; 2].concat());

        // YUYV with an odd start inside a pair.
        let data = [100, 90, 110, 240, 120, 128, 130, 128];
        let image = RawImage::packed(&data, Size::new(4, 1), Layout::Yuyv(color));
        let (_, whole) = convert(&image, None);
        let odd = Crop {
            x: 1,
            y: 0,
            size: Size::new(2, 1),
        };
        assert_eq!(convert(&image, Some(odd)).1, whole[4..12]);
    }

    #[test]
    fn shrinking_averages_areas() {
        let mut out = Vec::new();
        // 2x2 to 1x1.
        let data: Vec<u8> = [0, 100, 200, 40].iter().flat_map(|v| [*v; 4]).collect();
        shrink(&data, Size::new(2, 2), Size::new(1, 1), &mut out);
        assert_eq!(out, [85; 4]);
        // 3 to 2: the middle pixel is shared.
        let data: Vec<u8> = [30, 60, 90].iter().flat_map(|v| [*v; 4]).collect();
        shrink(&data, Size::new(3, 1), Size::new(2, 1), &mut out);
        assert_eq!(out, [[40; 4], [80; 4]].concat());
        // A flat picture stays flat at awkward ratios.
        let data = [255u8, 7, 100, 200].repeat(1366 * 97);
        shrink(&data, Size::new(1366, 97), Size::new(641, 46), &mut out);
        assert_eq!(out.len(), 641 * 46 * 4);
        assert!(out.chunks(4).all(|pixel| pixel == [255, 7, 100, 200]));
    }

    #[test]
    fn orientations_are_undone() {
        // The upright picture is
        //   1 2 3
        //   4 5 6
        let upright = [1u8, 2, 3, 4, 5, 6];
        let turn = |quarter_turns, flipped, turned: [u8; 6], size: Size| {
            let mut pixels: Vec<u8> = turned.iter().flat_map(|v| [*v; 4]).collect();
            let size = Orientation {
                quarter_turns,
                flipped,
            }
            .undo(&mut pixels, size);
            assert_eq!(size, Size::new(3, 2));
            let values: Vec<u8> = pixels.chunks(4).map(|p| p[0]).collect();
            assert_eq!(values, upright, "{quarter_turns} {flipped}");
        };
        let (wide, tall) = (Size::new(3, 2), Size::new(2, 3));
        turn(0, false, [1, 2, 3, 4, 5, 6], wide);
        turn(1, false, [3, 6, 2, 5, 1, 4], tall); // counter-clockwise
        turn(2, false, [6, 5, 4, 3, 2, 1], wide);
        turn(3, false, [4, 1, 5, 2, 6, 3], tall); // clockwise
        turn(0, true, [3, 2, 1, 6, 5, 4], wide);
        turn(1, true, [1, 4, 2, 5, 3, 6], tall);
    }

    #[test]
    fn cursors_blend_and_clip() {
        let cursor = CursorImage {
            pixels: [
                [255, 255, 255, 255],
                [0, 0, 0, 0],
                [50, 50, 50, 128],
                [9, 9, 9, 255],
            ]
            .concat(),
            size: Size::new(2, 2),
            hotspot: (1, 0),
        };
        let size = Size::new(3, 3);
        let base = [100u8, 100, 100, 255].repeat(9);
        let at = |position| {
            let mut target = base.clone();
            cursor.draw(&mut target, size, position);
            target.chunks(4).map(|p| p[0]).collect::<Vec<_>>()
        };
        assert_eq!(at((2, 1)), [100, 100, 100, 100, 255, 100, 100, 100, 9]);
        // Half transparent over 100: 50 + 100 * 127 / 255.
        assert_eq!(at((1, 0))[3], 100);
        // Clipped on every side, and entirely.
        assert_eq!(at((0, -1))[0], 9);
        assert_eq!(at((3, 2))[8], 255);
        for away in [(-5, 0), (0, 9), (i32::MIN, i32::MAX), (i32::MAX, i32::MIN)] {
            assert_eq!(at(away), [100; 9]);
        }
        CursorImage::default().draw(&mut base.clone(), size, (0, 0));
    }
}
