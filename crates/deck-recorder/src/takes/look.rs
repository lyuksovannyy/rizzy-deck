//! Effects on the picture: brightness, contrast, saturation and blur.
//!
//! They work on the planes of an NV12 picture, which is what the player and the writer have, so that nothing has to
//! go through the colors of the screen for them. In numbers it is the same: brightness and contrast change the luma as
//! they would change red, green and blue, and contrast and saturation move the colors away from gray, or to it.
//!
//! The blur comes first, and is a Gauss one whose width is a part of the height of the picture. So a small picture in
//! the player looks like the large one in the file. A wide blur is made on a smaller picture, where it is the same
//! and costs little.

use super::edit::Look;
use crate::compositor::{BufferPool, Purpose, parallel_bands};
use deck_core::media::{PixelFormat, VideoFrame};
use std::ops::Range;

/// The width of the strongest blur (the standard deviation), as a part of the height.
const WIDEST: f32 = 0.05;
/// A blur of twice this many pixels is made on a picture of half the size.
const NARROW: f32 = 2.0;
/// How much the brightness changes at most: gray becomes black or white.
const BRIGHTEST: f32 = 0.5;
/// The values of luma and chroma in a video.
const LUMA: Range<f32> = 16.0..235.0;
const CHROMA: Range<f32> = 16.0..240.0;
const GRAY: f32 = 128.0;

/// The picture with these effects, in the same size; for the player and for saving alike, as
/// [`VideoDrawer`](super::VideoDrawer) does the same for both. One without any effect is returned as it is, and any
/// other is NV12.
pub fn apply_look(look: &Look, picture: VideoFrame) -> VideoFrame {
    Looks::default().apply(look, &picture)
}

/// [`apply_look`] for one picture after the other.
#[derive(Default)]
pub(super) struct Looks {
    pool: BufferPool,
    /// What was asked last, and what came out. A screen often stands still.
    last: Option<(VideoFrame, Look, VideoFrame)>,
}

impl Looks {
    pub fn apply(&mut self, look: &Look, picture: &VideoFrame) -> VideoFrame {
        let plan = LookPlan::of(look);
        if plan.is_nothing() {
            return picture.clone();
        }
        if let Some((from, with, to)) = &self.last
            && from.data().as_ptr() == picture.data().as_ptr()
            && with == look
        {
            return to.clone();
        }
        let Some(made) = plan.apply(picture, &self.pool) else {
            return picture.clone();
        };
        self.last = Some((picture.clone(), *look, made.clone()));
        made
    }
}

/// `value * scale + offset`, within limits.
#[derive(Debug, Clone, PartialEq)]
struct Tone {
    scale: f32,
    offset: f32,
    limits: Range<f32>,
}

impl Tone {
    fn is_nothing(&self) -> bool {
        self.scale == 1.0 && self.offset == 0.0
    }

    #[inline]
    fn of(&self, value: f32) -> u8 {
        let new = value * self.scale + self.offset;
        // The cast cuts off what is behind the point.
        (new.max(self.limits.start).min(self.limits.end) + 0.5) as u8
    }

    fn table(&self) -> [u8; 256] {
        std::array::from_fn(|value| match self.is_nothing() {
            true => value as u8,
            false => self.of(value as f32),
        })
    }
}

/// What a look does to the planes.
#[derive(Debug, Clone, PartialEq)]
struct LookPlan {
    luma: Tone,
    chroma: Tone,
    /// The width of the blur as a part of the height.
    blur: f32,
}

impl LookPlan {
    fn of(look: &Look) -> Self {
        // What is no number changes nothing.
        let within = |value: f32, least: f32| match value.is_finite() {
            true => value.clamp(least, 1.0),
            false => 0.0,
        };
        let brightness = within(look.brightness, -1.0) * BRIGHTEST;
        let contrast = 1.0 + within(look.contrast, -1.0);
        let saturation = 1.0 + within(look.saturation, -1.0);
        let middle = f32::midpoint(LUMA.start, LUMA.end);
        let whole = LUMA.end - LUMA.start;
        let color = contrast * saturation;
        Self {
            luma: Tone {
                scale: contrast,
                offset: middle * (1.0 - contrast) + brightness * whole,
                limits: LUMA,
            },
            chroma: Tone {
                scale: color,
                offset: GRAY * (1.0 - color),
                limits: CHROMA,
            },
            blur: within(look.blur, 0.0) * WIDEST,
        }
    }

    fn is_nothing(&self) -> bool {
        self.luma.is_nothing() && self.chroma.is_nothing() && self.blur <= 0.0
    }

    /// `None` for a picture that cannot be converted, which does not happen with those that are decoded.
    fn apply(&self, picture: &VideoFrame, pool: &BufferPool) -> Option<VideoFrame> {
        let converted;
        let picture = match picture.format() {
            PixelFormat::Nv12 => picture,
            _ => {
                converted = picture.convert_to(PixelFormat::Nv12).ok()?;
                &converted
            }
        };
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        let stride = PixelFormat::Nv12.min_stride(picture.width());
        let mut out = pool.take();
        let (across, down) = (width.div_ceil(2), height.div_ceil(2));
        out.resize(stride * (height + down), 0);
        let (luma, chroma) = out.split_at_mut(stride * height);
        let wide = self.blur * height as f32;
        let plane = |index: usize, across: usize, rows: usize, step: usize| Plane {
            data: picture.plane_data(index).unwrap_or_default(),
            stride: picture.plane(index).map_or(0, |plane| plane.stride),
            across,
            rows,
            step,
        };
        plane(0, width, height, 1).change(wide, &self.luma, luma, stride);
        // It has half of the rows and columns.
        plane(1, across, down, 2).change(wide / 2.0, &self.chroma, chroma, stride);
        let data = pool.share(out);
        let format = PixelFormat::Nv12;
        let made = VideoFrame::packed(
            picture.width(),
            picture.height(),
            format,
            data,
            picture.pts(),
        );
        made.inspect_err(|error| log::warn!("a picture has no effects: {error}"))
            .ok()
    }
}

/// One plane of a picture, with `step` values next to each other for every place.
struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    across: usize,
    rows: usize,
    step: usize,
}

impl Plane<'_> {
    fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.stride..][..self.across * self.step]
    }

    /// Writes the plane with a blur of this width and then the tone.
    fn change(&self, wide: f32, tone: &Tone, out: &mut [u8], stride: usize) {
        const FOR: Purpose = Purpose::Watching;
        let len = self.across * self.step;
        // It would be the same picture.
        if wide < 0.05 {
            let table = tone.table();
            parallel_bands(FOR, out, stride, |first, band| {
                for (n, out) in band.chunks_mut(stride).enumerate() {
                    for (out, value) in out.iter_mut().zip(self.row(first + n)) {
                        *out = table[usize::from(*value)];
                    }
                }
            });
            return;
        }
        let mut less = 1;
        while wide / less as f32 >= 2.0 * NARROW {
            less *= 2;
        }
        let (small, across, rows) = self.shrunk(FOR, less);
        // Making it smaller and larger again blurs as well: as a box of its pixels does, and as a line between two.
        let own = match less {
            1 => 0.0,
            _ => (1.0 - 1.0 / (less * less) as f32) / 12.0 + 1.0 / 6.0,
        };
        let small_wide = wide / less as f32;
        let weights = weights((small_wide * small_wide - own).sqrt());
        let small_len = across * self.step;
        let mut sideways = vec![0.0; small.len()];
        parallel_bands(FOR, &mut sideways, small_len, |first, band| {
            let mut padded = Vec::new();
            for (n, out) in band.chunks_exact_mut(small_len).enumerate() {
                let row = &small[(first + n) * small_len..][..small_len];
                blur_row(row, self.step, &weights, &mut padded, out);
            }
        });
        // Its rows are weighed as a whole, which the compiler does for several values at once.
        let weigh = |y: usize, out: &mut [f32]| {
            let row = |y: usize| &sideways[y * small_len..][..small_len];
            let middle = weights[0];
            for (out, value) in out.iter_mut().zip(row(y)) {
                *out = value * middle;
            }
            for (away, weight) in weights.iter().enumerate().skip(1) {
                let (above, below) = (row(y.saturating_sub(away)), row((y + away).min(rows - 1)));
                for ((out, a), b) in out.iter_mut().zip(above).zip(below) {
                    *out += (a + b) * weight;
                }
            }
        };
        if less == 1 {
            parallel_bands(FOR, out, stride, |first, band| {
                let mut row = vec![0.0; len];
                for (n, out) in band.chunks_mut(stride).enumerate() {
                    weigh(first + n, &mut row);
                    for (out, value) in out.iter_mut().zip(&row) {
                        *out = tone.of(*value);
                    }
                }
            });
            return;
        }
        let mut blurred = vec![0.0; small.len()];
        parallel_bands(FOR, &mut blurred, small_len, |first, band| {
            for (n, out) in band.chunks_exact_mut(small_len).enumerate() {
                weigh(first + n, out);
            }
        });
        let columns: Vec<_> = (0..self.across).map(|x| between(x, less, across)).collect();
        parallel_bands(FOR, out, stride, |first, band| {
            let mut row = vec![0.0; small_len];
            for (n, out) in band.chunks_mut(stride).enumerate() {
                let (above, part) = between(first + n, less, rows);
                let below = (above + 1).min(rows - 1);
                let above = &blurred[above * small_len..][..small_len];
                let below = &blurred[below * small_len..][..small_len];
                for ((out, a), b) in row.iter_mut().zip(above).zip(below) {
                    *out = a + (b - a) * part;
                }
                for (out, (left, part)) in out.chunks_exact_mut(self.step).zip(&columns) {
                    let right = (left + 1).min(across - 1);
                    for (c, out) in out.iter_mut().enumerate() {
                        let (a, b) = (row[left * self.step + c], row[right * self.step + c]);
                        *out = tone.of(a + (b - a) * part);
                    }
                }
            }
        });
    }

    /// The mean of every `less` by `less` places, and how many there are across and down.
    fn shrunk(&self, purpose: Purpose, less: usize) -> (Vec<f32>, usize, usize) {
        let (across, rows) = (self.across.div_ceil(less), self.rows.div_ceil(less));
        let len = across * self.step;
        let mut out = vec![0.0; len * rows];
        parallel_bands(purpose, &mut out, len, |first, band| {
            for (n, out) in band.chunks_exact_mut(len).enumerate() {
                let top = (first + n) * less;
                let bottom = (top + less).min(self.rows);
                for y in top..bottom {
                    let row = self.row(y);
                    if less == 1 {
                        for (out, value) in out.iter_mut().zip(row) {
                            *out = f32::from(*value);
                        }
                        continue;
                    }
                    for (out, values) in out
                        .chunks_exact_mut(self.step)
                        .zip(row.chunks(less * self.step))
                    {
                        for (c, out) in out.iter_mut().enumerate() {
                            let own = values.iter().skip(c).step_by(self.step);
                            let sum: u32 = own.map(|value| u32::from(*value)).sum();
                            // At the right end there may be fewer.
                            *out += sum as f32 / (values.len() / self.step) as f32;
                        }
                    }
                }
                if less > 1 {
                    let share = 1.0 / (bottom - top) as f32;
                    out.iter_mut().for_each(|out| *out *= share);
                }
            }
        });
        (out, across, rows)
    }
}

/// Between which two of the `count` places of the smaller picture a place of the large one is: the first of them, and
/// how far it is to the second.
fn between(at: usize, less: usize, count: usize) -> (usize, f32) {
    let place = ((at as f32 + 0.5) / less as f32 - 0.5).clamp(0.0, (count - 1) as f32);
    (place as usize, place.fract())
}

/// The weights of a place and of those next to it on either side, which are 1 in all.
fn weights(wide: f32) -> Vec<f32> {
    let count = (3.0 * wide).ceil().max(1.0) as usize;
    let of = |away: usize| {
        let away = away as f32 / wide.max(0.01);
        (-0.5 * away * away).exp()
    };
    let mut all: Vec<f32> = (0..=count).map(of).collect();
    let sum = all[0] + 2.0 * all[1..].iter().sum::<f32>();
    all.iter_mut().for_each(|weight| *weight /= sum);
    all
}

fn blur_row(row: &[f32], step: usize, weights: &[f32], padded: &mut Vec<f32>, out: &mut [f32]) {
    let around = weights.len() - 1;
    padded.clear();
    // Beyond the edge it goes on as at the edge.
    for _ in 0..around {
        padded.extend_from_slice(&row[..step]);
    }
    padded.extend_from_slice(row);
    for _ in 0..around {
        padded.extend_from_slice(&row[row.len() - step..]);
    }
    let at = |from: usize| &padded[from..][..row.len()];
    for (out, value) in out.iter_mut().zip(row) {
        *out = value * weights[0];
    }
    for (away, weight) in weights.iter().enumerate().skip(1) {
        let (left, right) = (at((around - away) * step), at((around + away) * step));
        for ((out, a), b) in out.iter_mut().zip(left).zip(right) {
            *out += (a + b) * weight;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A picture of this size whose luma and colors these say, by place.
    fn made(
        (width, height): (u32, u32),
        luma: impl Fn(u32, u32) -> u8,
        chroma: impl Fn(u32, u32) -> [u8; 2],
    ) -> VideoFrame {
        let stride = PixelFormat::Nv12.min_stride(width) as u32;
        let mut data = Vec::new();
        for y in 0..height {
            data.extend((0..stride).map(|x| luma(x.min(width - 1), y)));
        }
        for y in 0..height.div_ceil(2) {
            data.extend((0..stride / 2).flat_map(|x| chroma(x, y)));
        }
        VideoFrame::packed(width, height, PixelFormat::Nv12, data, Duration::ZERO).unwrap()
    }

    fn plain(luma: u8, chroma: [u8; 2]) -> VideoFrame {
        made((32, 16), |_, _| luma, |_, _| chroma)
    }

    /// The luma and the colors of a picture that is the same everywhere.
    fn only(picture: &VideoFrame) -> (u8, [u8; 2]) {
        let (luma, chroma) = (picture.plane_data(0).unwrap(), picture.plane_data(1));
        let first = [chroma.unwrap()[0], chroma.unwrap()[1]];
        assert!(luma[..32 * 16].iter().all(|value| *value == luma[0]));
        assert!(
            chroma
                .unwrap()
                .as_chunks::<2>()
                .0
                .iter()
                .all(|c| *c == first)
        );
        (luma[0], first)
    }

    #[test]
    fn a_picture_without_effects_stays_what_it_is() {
        let picture = plain(3, [255, 0]);
        let same = apply_look(&Look::default(), picture.clone());
        assert_eq!(same.data().as_ptr(), picture.data().as_ptr());
        let nonsense = Look {
            brightness: f32::NAN,
            blur: -3.0,
            ..Look::default()
        };
        let same = apply_look(&nonsense, picture.clone());
        assert_eq!(same.data().as_ptr(), picture.data().as_ptr());
    }

    #[test]
    fn brightness_contrast_and_saturation_on_known_colors() {
        let of = |look: Look, luma, chroma| only(&apply_look(&look, plain(luma, chroma)));
        let brighter = |by| Look {
            brightness: by,
            ..Look::default()
        };
        // Halfway from gray to white, and all the way in both directions. The colors stay.
        assert_eq!(of(brighter(0.5), 126, [90, 200]), (181, [90, 200]));
        assert_eq!(of(brighter(1.0), 126, [90, 200]), (235, [90, 200]));
        assert_eq!(of(brighter(-1.0), 125, [90, 200]).0, 16);
        assert_eq!(of(brighter(9.0), 126, [90, 200]).0, 235);

        let contrast = |by| Look {
            contrast: by,
            ..Look::default()
        };
        // Nothing but gray is left, or everything is twice as far from it.
        assert_eq!(of(contrast(-1.0), 30, [90, 200]), (126, [128, 128]));
        assert_eq!(of(contrast(1.0), 100, [118, 140]), (75, [108, 152]));
        assert_eq!(of(contrast(1.0), 30, [30, 240]), (16, [16, 240]));

        let color = |by| Look {
            saturation: by,
            ..Look::default()
        };
        assert_eq!(of(color(-1.0), 100, [90, 200]), (100, [128, 128]));
        assert_eq!(of(color(0.5), 100, [108, 148]), (100, [98, 158]));
    }

    #[test]
    fn it_is_what_the_same_change_does_to_red_green_and_blue() {
        let look = Look {
            brightness: 0.2,
            contrast: -0.3,
            ..Look::default()
        };
        let rgb = |picture: &VideoFrame| {
            let picture = picture.convert_to(PixelFormat::Bgra8).unwrap();
            [2, 1, 0].map(|at| f32::from(picture.data()[at]))
        };
        let before = plain(110, [100, 160]);
        let after = rgb(&apply_look(&look, before.clone()));
        for (before, after) in rgb(&before).into_iter().zip(after) {
            let wanted = (before - 127.5) * 0.7 + 127.5 + 0.1 * 255.0;
            assert!((after - wanted).abs() < 2.0, "{after} instead of {wanted}");
        }
    }

    /// How wide the edge in the middle of a row is: the standard deviation of its slope.
    fn wide(row: &[u8]) -> f64 {
        let slope = |x: usize| f64::from(row[x + 1]) - f64::from(row[x]);
        let all: f64 = (0..row.len() - 1).map(slope).sum();
        let mean: f64 = (0..row.len() - 1).map(|x| x as f64 * slope(x)).sum::<f64>() / all;
        let far = |x: usize| (x as f64 - mean).powi(2) * slope(x);
        ((0..row.len() - 1).map(far).sum::<f64>() / all).sqrt()
    }

    #[test]
    fn a_blur_is_as_wide_as_it_should_be() {
        let size = (800, 400);
        let across = made(size, |x, _| if x < 400 { 16 } else { 235 }, |_, _| [128; 2]);
        let down = made(size, |_, y| if y < 200 { 16 } else { 235 }, |_, _| [128; 2]);
        for blur in [0.02, 0.05, 0.1, 0.19, 0.2, 0.5, 1.0] {
            let look = Look {
                blur,
                ..Look::default()
            };
            let wanted = f64::from(blur * WIDEST) * 400.0;
            let picture = apply_look(&look, across.clone());
            let row = &picture.plane_data(0).unwrap()[100 * picture.stride()..][..800];
            let found = wide(row);
            assert!(
                (found - wanted).abs() < 0.04 * wanted + 0.12,
                "{blur}: {found} instead of {wanted}"
            );
            let picture = apply_look(&look, down.clone());
            let luma = picture.plane_data(0).unwrap().iter();
            let column: Vec<u8> = luma.skip(7).step_by(picture.stride()).copied().collect();
            let found = wide(&column[..400]);
            assert!(
                (found - wanted).abs() < 0.04 * wanted + 0.12,
                "{blur}: {found}"
            );
        }
    }

    #[test]
    fn a_blur_keeps_plain_colors_and_the_whole_light() {
        let look = Look {
            blur: 0.7,
            ..Look::default()
        };
        assert_eq!(
            only(&apply_look(&look, plain(97, [40, 200]))),
            (97, [40, 200])
        );
        // Red at the left and blue at the right: each of both colors goes its own way.
        let picture = made(
            (320, 200),
            |_, _| 100,
            |x, _| if x < 80 { [90, 240] } else { [240, 110] },
        );
        let blurred = apply_look(&look, picture);
        let row = &blurred.plane_data(1).unwrap()[50 * blurred.stride()..][..320];
        assert_eq!((&row[..2], &row[318..]), (&[90, 240][..], &[240, 110][..]));
        // The edge is between two places.
        let middle = [158, 159].map(|n| row[n].midpoint(row[n + 2]));
        assert!(
            middle[0].abs_diff(165) < 2 && middle[1].abs_diff(175) < 2,
            "{middle:?}"
        );
        // Also where the size is odd, and smaller than the blur is wide.
        for size in [(33, 17), (1, 1), (3, 5)] {
            let small = apply_look(&look, made(size, |_, _| 50, |_, _| [60, 70]));
            assert_eq!((small.width(), small.height()), size);
            assert!(
                small.plane_data(0).unwrap()[..size.0 as usize]
                    .iter()
                    .all(|v| *v == 50)
            );
        }
    }

    #[test]
    fn the_same_picture_is_made_once() {
        let mut looks = Looks::default();
        let look = Look {
            brightness: 0.1,
            ..Look::default()
        };
        let picture = plain(100, [128; 2]);
        let first = looks.apply(&look, &picture);
        assert_eq!(
            looks.apply(&look, &picture).data().as_ptr(),
            first.data().as_ptr()
        );
        let other = Look {
            brightness: 0.3,
            ..look
        };
        assert_ne!(only(&looks.apply(&other, &picture)), only(&first));
    }
}
