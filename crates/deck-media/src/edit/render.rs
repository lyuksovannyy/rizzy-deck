//! Making the pixels of a changed picture.

use super::PictureEdit;
use crate::levels::{Area, Turn};
use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};
use std::num::NonZero;
use std::thread::available_parallelism;

/// How much of the picture is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// What is saved.
    Result,
    /// The whole frame, for choosing the crop. Where straightening leaves something empty it is transparent.
    Frame,
}

/// The picture with everything that is changed about it. `source` is the original, which is `size` large, or a smaller
/// copy of it: then the result is as much smaller.
pub fn render(source: &RgbaImage, size: (u32, u32), edit: &PictureEdit, part: Part) -> RgbaImage {
    let size = (size.0.max(1), size.1.max(1));
    let geometry = &edit.geometry;
    let frame = geometry.frame(size);
    let (area, wanted) = match part {
        Part::Result => (geometry.area(size), geometry.size(size)),
        Part::Frame => {
            let whole = Area {
                x: 0,
                y: 0,
                width: frame.0,
                height: frame.1,
            };
            (whole, frame)
        }
    };
    let mut pixels = source.clone();
    edit.look.apply(&mut pixels);
    for cover in &edit.covers {
        cover.apply(&mut pixels, size);
    }
    let mut pixels = turned(pixels, geometry.turn);
    if geometry.is_flipped {
        imageops::flip_horizontal_in_place(&mut pixels);
    }
    // How many pixels of the copy there are for one of the original.
    let scale = (
        f64::from(pixels.width()) / f64::from(frame.0),
        f64::from(pixels.height()) / f64::from(frame.1),
    );
    let of_copy = |length: u32, scale: f64| (f64::from(length) * scale).round().max(1.0) as u32;
    let cut = if geometry.angle() == 0.0 {
        let x = ((f64::from(area.x) * scale.0).round() as u32).min(pixels.width() - 1);
        let y = ((f64::from(area.y) * scale.1).round() as u32).min(pixels.height() - 1);
        let width = of_copy(area.width, scale.0).min(pixels.width() - x);
        let height = of_copy(area.height, scale.1).min(pixels.height() - y);
        match (width, height) == pixels.dimensions() {
            true => pixels,
            false => imageops::crop_imm(&pixels, x, y, width, height).to_image(),
        }
    } else {
        let new = (of_copy(area.width, scale.0), of_copy(area.height, scale.1));
        let place = |x: u32, y: u32| {
            // The middle of the pixel.
            let along = |at: u32, start: u32, length: u32, new: u32| {
                f64::from(start) + (f64::from(at) + 0.5) * f64::from(length) / f64::from(new)
            };
            let at = (
                along(x, area.x, area.width, new.0),
                along(y, area.y, area.height, new.1),
            );
            let (x, y) = geometry.unstraightened(at, frame);
            (x * scale.0, y * scale.1)
        };
        sampled(&pixels, new, place, part == Part::Frame)
    };
    let new = match (wanted.0, wanted.1) == (area.width, area.height) {
        true => cut.dimensions(),
        false => (of_copy(wanted.0, scale.0), of_copy(wanted.1, scale.1)),
    };
    let mut new = resized(cut, new);
    if !edit.marks.is_empty() {
        let places = geometry.places(size, part == Part::Frame);
        let share = |own: u32, whole: u32| own as f32 / whole as f32;
        let smaller = (share(new.width(), wanted.0), share(new.height(), wanted.1));
        let places = places.then(smaller, (0.0, 0.0));
        for mark in &edit.marks {
            mark.draw(&mut new, &places);
        }
    }
    new
}

fn turned(picture: RgbaImage, turn: Turn) -> RgbaImage {
    match u8::from(turn) {
        1 => imageops::rotate90(&picture),
        2 => {
            let mut picture = picture;
            imageops::rotate180_in_place(&mut picture);
            picture
        }
        3 => imageops::rotate270(&picture),
        _ => picture,
    }
}

/// A picture of this size, each pixel of which is taken from a place between those of another one.
fn sampled(
    from: &RgbaImage,
    (width, height): (u32, u32),
    place: impl Fn(u32, u32) -> (f64, f64) + Sync,
    has_empty: bool,
) -> RgbaImage {
    let (right, bottom) = (from.width() - 1, from.height() - 1);
    let sample = |x: u32, y: u32| -> [u8; 4] {
        let (x, y) = place(x, y);
        let is_outside =
            x < 0.0 || y < 0.0 || x > f64::from(from.width()) || y > f64::from(from.height());
        if has_empty && is_outside {
            return [0; 4];
        }
        let (x, y) = (
            (x - 0.5).clamp(0.0, f64::from(right)),
            (y - 0.5).clamp(0.0, f64::from(bottom)),
        );
        let (left, top) = (x as u32, y as u32);
        let (across, down) = (x.fract() as f32, y.fract() as f32);
        let (next, below) = ((left + 1).min(right), (top + 1).min(bottom));
        let four = [
            (left, top, (1.0 - across) * (1.0 - down)),
            (next, top, across * (1.0 - down)),
            (left, below, (1.0 - across) * down),
            (next, below, across * down),
        ];
        // The color of what cannot be seen does not count.
        let mut sum = [0.0_f32; 4];
        for (x, y, share) in four {
            let Rgba([r, g, b, a]) = *from.get_pixel(x, y);
            let seen = share * f32::from(a);
            for (sum, value) in sum.iter_mut().zip([r, g, b]) {
                *sum += f32::from(value) * seen;
            }
            sum[3] += seen;
        }
        let [r, g, b, alpha] = sum;
        if alpha <= 0.0 {
            return [0; 4];
        }
        let color = |sum: f32| (sum / alpha + 0.5) as u8;
        [color(r), color(g), color(b), (alpha + 0.5) as u8]
    };
    let mut new = RgbaImage::new(width, height);
    let pixels = new.as_chunks_mut::<4>().0;
    let threads = available_parallelism().map_or(1, NonZero::get) as u32;
    let rows = height.div_ceil(threads).max(16);
    let sample = &sample;
    std::thread::scope(|scope| {
        let parts = pixels.chunks_mut(width as usize * rows as usize);
        for (part, pixels) in (0..).zip(parts) {
            scope.spawn(move || {
                for (y, row) in (part * rows..).zip(pixels.chunks_mut(width as usize)) {
                    for (x, pixel) in (0..).zip(row) {
                        *pixel = sample(x, y);
                    }
                }
            });
        }
    });
    new
}

fn resized(mut picture: RgbaImage, (width, height): (u32, u32)) -> RgbaImage {
    if picture.dimensions() == (width, height) {
        return picture;
    }
    let is_transparent = picture
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] < 255);
    if is_transparent {
        // Or the color of what cannot be seen would show at the edges.
        for [r, g, b, a] in picture.as_chunks_mut::<4>().0 {
            let seen = |value: u8| ((u16::from(value) * u16::from(*a) + 127) / 255) as u8;
            [*r, *g, *b] = [seen(*r), seen(*g), seen(*b)];
        }
    }
    let is_larger = width > picture.width() || height > picture.height();
    let filter = match is_larger {
        true => FilterType::CatmullRom,
        false => FilterType::Lanczos3,
    };
    let mut new = imageops::resize(&picture, width, height, filter);
    if is_transparent {
        for [r, g, b, a] in new.as_chunks_mut::<4>().0 {
            if *a > 0 {
                let color = |value: u8| (u16::from(value) * 255 / u16::from(*a)).min(255) as u8;
                [*r, *g, *b] = [color(*r), color(*g), color(*b)];
            }
        }
    }
    new
}

/// A copy that is half as large, for looking at it. `None` if it would be too small to be of use.
pub fn halved(picture: &RgbaImage) -> Option<RgbaImage> {
    const SMALLEST: u32 = 512;
    let (width, height) = picture.dimensions();
    if width.max(height) <= SMALLEST {
        return None;
    }
    Some(imageops::thumbnail(
        picture,
        width.div_ceil(2),
        height.div_ceil(2),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Geometry, Look};

    /// Each pixel has a color of its own.
    fn picture(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| Rgba([x as u8, y as u8, 9, 255]))
    }

    fn made(picture: &RgbaImage, geometry: Geometry, part: Part) -> RgbaImage {
        let edit = PictureEdit {
            geometry,
            ..PictureEdit::default()
        };
        render(picture, picture.dimensions(), &edit, part)
    }

    #[test]
    fn without_a_change_every_pixel_stays() {
        let picture = picture(31, 17);
        let same = made(&picture, Geometry::default(), Part::Result);
        assert!(same == picture);
        assert!(made(&picture, Geometry::default(), Part::Frame) == picture);
    }

    #[test]
    fn turning_flipping_and_cropping_lose_nothing() {
        let picture = picture(40, 30);
        let size = picture.dimensions();
        let mut now = Geometry::default();
        now.turn(Turn::quarters(1), size);
        let expected = imageops::rotate90(&picture);
        assert!(made(&picture, now, Part::Result) == expected);
        now.flip(size);
        let expected = imageops::flip_horizontal(&expected);
        assert!(made(&picture, now, Part::Result) == expected);
        now.turn(Turn::quarters(1), size);
        let expected = imageops::rotate90(&expected);
        assert!(made(&picture, now, Part::Result) == expected);
        let area = Area {
            x: 3,
            y: 5,
            width: 11,
            height: 7,
        };
        now.set_crop(Some(area), size);
        let expected = imageops::crop_imm(&expected, 3, 5, 11, 7).to_image();
        assert!(made(&picture, now, Part::Result) == expected);
        assert_eq!(made(&picture, now, Part::Frame).dimensions(), (40, 30));
    }

    #[test]
    fn straightening_turns_around_the_middle() {
        // White, with a black dot to the right of the middle.
        let mut picture = RgbaImage::from_pixel(201, 201, Rgba([255; 4]));
        for (x, y) in (178..183).flat_map(|x| (98..103).map(move |y| (x, y))) {
            picture.put_pixel(x, y, Rgba([0, 0, 0, 255]));
        }
        let mut now = Geometry::default();
        now.set_straighten(30.0, (201, 201));
        let frame = made(&picture, now, Part::Frame);
        // Clockwise is down on the right side.
        let at = |degrees: f64| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let (x, y) = (100.5 + 80.0 * cos, 100.5 + 80.0 * sin);
            frame.get_pixel(x as u32, y as u32).0
        };
        assert!(at(30.0)[0] < 60, "{:?}", at(30.0));
        assert_eq!(at(0.0), [255; 4]);
        // The corners are empty, and the result has none.
        assert_eq!(frame.get_pixel(0, 0)[3], 0);
        let result = made(&picture, now, Part::Result);
        assert!(result.pixels().all(|pixel| pixel[3] == 255));
    }

    #[test]
    fn what_cannot_be_seen_has_no_color() {
        let half = RgbaImage::from_fn(64, 64, |x, _| match x < 32 {
            true => Rgba([255, 0, 0, 255]),
            false => Rgba([0, 255, 0, 0]),
        });
        for geometry in [
            Geometry {
                size: Some((20, 20)),
                ..Geometry::default()
            },
            Geometry {
                straighten: 10.0,
                ..Geometry::default()
            },
        ] {
            let new = made(&half, geometry, Part::Result);
            let green = new.pixels().filter(|pixel| pixel[3] > 8 && pixel[1] > 12);
            assert_eq!(green.count(), 0);
        }
    }

    #[test]
    fn a_smaller_copy_gives_a_smaller_result_of_the_same() {
        let large = RgbaImage::from_fn(1200, 800, |x, y| {
            Rgba([(x / 5) as u8, (y / 4) as u8, 100, 255])
        });
        let small = halved(&large).unwrap();
        assert_eq!(small.dimensions(), (600, 400));
        assert!(halved(&picture(512, 3)).is_none());
        let mut edit = PictureEdit::default();
        let area = Area {
            x: 100,
            y: 60,
            width: 900,
            height: 600,
        };
        edit.geometry.turn(Turn::quarters(2), (1200, 800));
        edit.geometry.set_crop(Some(area), (1200, 800));
        edit.geometry.set_straighten(5.0, (1200, 800));
        edit.look = Look {
            contrast: 0.2,
            ..Look::default()
        };
        edit.geometry.size = Some((450, 300));
        let one = render(&large, (1200, 800), &edit, Part::Result);
        let other = render(&small, (1200, 800), &edit, Part::Result);
        assert_eq!(
            (one.dimensions(), other.dimensions()),
            ((450, 300), (225, 150))
        );
        for (x, y) in [(10, 10), (112, 75), (220, 140)] {
            let (a, b) = (one.get_pixel(x * 2, y * 2), other.get_pixel(x, y));
            let near = a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) <= 3);
            assert!(near, "{a:?} {b:?}");
        }
    }
}
