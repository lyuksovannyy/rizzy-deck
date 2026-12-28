//! Making a picture of a screen one that Tesseract reads well: dark letters on light ground, about as
//! large as in a scan of a page.
//!
//! Tesseract could decide by itself what is ink in each place (its `thresholding_method`). With both dark
//! and light parts in a picture it still reads one of them only, so that is done here.

use super::OcrError;
use crate::Area;
use crate::codes::with_border;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, GrayImage, ImageEncoder as _, Luma};
use std::sync::Arc;

/// The border around the picture: letters at the very edge are missed.
const BORDER: u32 = 10;
/// Tesseract refuses pictures with a side longer than this.
const LONGEST: u32 = 32_767 - 2 * BORDER;

/// A picture for Tesseract.
pub(super) struct Prepared {
    /// The file.
    pub png: Arc<[u8]>,
    scale: u32,
    size: (u32, u32),
}

/// How much larger a picture of this size becomes. The letters of a screen are small, but a large
/// picture has more of them and would take too long.
fn scale(width: u32, height: u32) -> u32 {
    let pixels = u64::from(width) * u64::from(height);
    let wanted = match pixels {
        0..=2_000_000 => 3,
        2_000_001..=9_000_000 => 2,
        _ => 1,
    };
    wanted.min(LONGEST / width.max(height)).max(1)
}

pub(super) fn prepare(mut grey: GrayImage) -> Result<Prepared, OcrError> {
    let failed = |detail: String| OcrError::Failed { detail };
    let size = grey.dimensions();
    if size.0.max(size.1) > LONGEST {
        return Err(failed("the picture is too long".into()));
    }
    if is_mixed(&grey) {
        grey = even(&flat(&grey));
    }
    // There is more ground than letters.
    let mut ground = median(grey.as_raw().iter().copied());
    if ground < 128 {
        imageops::invert(&mut grey);
        ground = 255 - ground;
    }
    let scale = scale(size.0, size.1);
    if scale > 1 {
        let (width, height) = (size.0 * scale, size.1 * scale);
        grey = imageops::resize(&grey, width, height, FilterType::CatmullRom);
    }
    let grey = with_border(&grey, BORDER, ground);
    Ok(Prepared {
        png: encode(&grey)?.into(),
        scale,
        size,
    })
}

/// The picture as a PNG file.
pub(super) fn encode(grey: &GrayImage) -> Result<Vec<u8>, OcrError> {
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Up)
        .write_image(
            grey.as_raw(),
            grey.width(),
            grey.height(),
            ExtendedColorType::L8,
        )
        .map_err(|error| OcrError::Failed {
            detail: error.to_string(),
        })?;
    Ok(png)
}

/// A picture for the services of the systems, which see for themselves what is dark and what is light, but
/// miss small letters and those at the edge.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) struct Fitted {
    /// The picture with its border.
    pub grey: GrayImage,
    /// How much larger it is than the original, in each direction.
    scale: (f64, f64),
    size: (u32, u32),
}

/// Makes a small picture larger, and one that is too large with its border as small as it has to be.
#[cfg(any(windows, target_os = "macos", test))]
pub(super) fn fit(mut grey: GrayImage, longest: u32) -> Fitted {
    let size = grey.dimensions();
    let ground = median(grey.as_raw().iter().copied());
    let most = longest.saturating_sub(2 * BORDER).max(1);
    let side = size.0.max(size.1);
    let is_small = u64::from(size.0) * u64::from(size.1) <= 2_000_000;
    let (width, height) = if side > most {
        let fitted = |of: u32| (u64::from(of) * u64::from(most) / u64::from(side)).max(1) as u32;
        (fitted(size.0), fitted(size.1))
    } else if is_small && side * 2 <= most {
        (size.0 * 2, size.1 * 2)
    } else {
        size
    };
    if (width, height) != size {
        grey = imageops::resize(&grey, width, height, FilterType::CatmullRom);
    }
    Fitted {
        grey: with_border(&grey, BORDER, ground),
        scale: (
            f64::from(width) / f64::from(size.0),
            f64::from(height) / f64::from(size.1),
        ),
        size,
    }
}

#[cfg(any(windows, target_os = "macos", test))]
impl Fitted {
    /// Where something in this picture is in the original one.
    pub fn original(&self, x: f64, y: f64, width: f64, height: f64) -> Area {
        let place = |start: f64, length: f64, scale: f64, size: u32| {
            let at = |place: f64| (place - f64::from(BORDER)) / scale;
            // What is below zero becomes zero.
            let from = (at(start).floor() as u32).min(size - 1);
            let end = (at(start + length).ceil() as u32).clamp(from + 1, size);
            (from, end - from)
        };
        let (x, width) = place(x, width, self.scale.0, self.size.0);
        let (y, height) = place(y, height, self.scale.1, self.size.1);
        Area {
            x,
            y,
            width,
            height,
        }
    }
}

/// Puts everything on a white ground: how dark a pixel is then says how different it is from what is around
/// it. So bright letters on a dark window and dark ones on a light page both become dark ones on white.
fn flat(grey: &GrayImage) -> GrayImage {
    /// The ground is looked for once for so many pixels in each direction, in this distance around them, and
    /// in every so many of those. A line of a letter has to be thinner than the distance.
    const STEP: u32 = 4;
    const AROUND: u32 = 16;
    const EVERY: usize = 2;
    let (width, height) = grey.dimensions();
    let (columns, rows) = (width.div_ceil(STEP), height.div_ceil(STEP));
    let ground: Vec<u8> = (0..rows)
        .flat_map(|row| (0..columns).map(move |column| (column, row)))
        .map(|(column, row)| {
            let span = |at: u32, side: u32| {
                let middle = (at * STEP + STEP / 2).min(side - 1);
                (middle.saturating_sub(AROUND)..(middle + AROUND + 1).min(side)).step_by(EVERY)
            };
            let across = span(column, width);
            let pixels = span(row, height)
                .flat_map(|y| across.clone().map(move |x| (x, y)))
                .map(|(x, y)| grey.get_pixel(x, y).0[0]);
            median(pixels)
        })
        .collect();
    GrayImage::from_fn(width, height, |x, y| {
        let value = grey.get_pixel(x, y).0[0];
        let (column, row) = (x / STEP, y / STEP);
        // Where two grounds meet, the nearer one in brightness is that of the pixel. Otherwise the border
        // between them would be a line of ink.
        let differences = [
            (column, row),
            (column.saturating_sub(1), row),
            ((column + 1).min(columns - 1), row),
            (column, row.saturating_sub(1)),
            (column, (row + 1).min(rows - 1)),
        ]
        .map(|(column, row)| value.abs_diff(ground[(row * columns + column) as usize]));
        Luma([255 - differences.into_iter().min().unwrap_or(0)])
    })
}

/// Makes the letters equally dark everywhere, or the faint ones of one part would be ground beside the
/// black ones of another.
fn even(flat: &GrayImage) -> GrayImage {
    /// How large the parts are that are looked at together with those around them.
    const PART: u32 = 32;
    /// What is fainter than this stays faint: it is no letter.
    const LEAST: u8 = 48;
    let (width, height) = flat.dimensions();
    let (columns, rows) = (width.div_ceil(PART), height.div_ceil(PART));
    let mut darkest = GrayImage::new(columns, rows);
    for (x, y, value) in flat.enumerate_pixels() {
        let part = darkest.get_pixel_mut(x / PART, y / PART);
        part.0[0] = part.0[0].max(255 - value.0[0]);
    }
    let around = GrayImage::from_fn(columns, rows, |column, row| {
        let span = |at: u32, count: u32| at.saturating_sub(1)..(at + 2).min(count);
        let parts = span(row, rows).flat_map(|y| span(column, columns).map(move |x| (x, y)));
        let values = parts.map(|(x, y)| darkest.get_pixel(x, y).0[0]);
        Luma([values.max().unwrap_or(0).max(LEAST)])
    });
    GrayImage::from_fn(width, height, |x, y| {
        let ink = u32::from(255 - flat.get_pixel(x, y).0[0]);
        let most = u32::from(around.get_pixel(x / PART, y / PART).0[0]);
        // Never more than 255, as it is a part of the most.
        Luma([255 - (ink * 255 / most) as u8])
    })
}

/// Whether a good part of the picture has a dark ground and another one a light one, such as a window in
/// front of another, or a page with a dark bar.
fn is_mixed(grey: &GrayImage) -> bool {
    /// How many fields there are at most in a row and in a column, and how small they may be.
    const FIELDS: u32 = 12;
    const LEAST: u32 = 16;
    /// How much of the picture has to be of either kind: one field of this many.
    const PART: usize = 8;
    let (width, height) = grey.dimensions();
    let count = |side: u32| (side / LEAST).clamp(1, FIELDS);
    let (columns, rows) = (count(width), count(height));
    let (mut dark, mut light) = (0, 0);
    for row in 0..rows {
        for column in 0..columns {
            let (x, y) = (column * width / columns, row * height / rows);
            let (right, bottom) = ((column + 1) * width / columns, (row + 1) * height / rows);
            let field = imageops::crop_imm(grey, x, y, right - x, bottom - y).to_image();
            // In a field, too, there is more ground than letters.
            match median(field.into_raw().into_iter()) {
                0..=100 => dark += 1,
                156..=255 => light += 1,
                _ => {}
            }
        }
    }
    dark.min(light) * PART >= (columns * rows) as usize
}

impl Prepared {
    /// Where something in the prepared picture is in the original one.
    pub fn original(&self, area: Area) -> Area {
        let place = |start: u32, length: u32, size: u32| {
            let from = (start.saturating_sub(BORDER) / self.scale).min(size - 1);
            let end = start.saturating_add(length).saturating_sub(BORDER);
            let end = end.div_ceil(self.scale).clamp(from + 1, size);
            (from, end - from)
        };
        let (x, width) = place(area.x, area.width, self.size.0);
        let (y, height) = place(area.y, area.height, self.size.1);
        Area {
            x,
            y,
            width,
            height,
        }
    }
}

/// White if there is nothing.
fn median(values: impl Iterator<Item = u8>) -> u8 {
    let (mut counts, mut all) = ([0_u32; 256], 0_u32);
    for value in values {
        counts[usize::from(value)] += 1;
        all += 1;
    }
    let half = all / 2;
    let mut sum = 0;
    let found = counts.iter().position(|count| {
        sum += count;
        sum > half
    });
    found.unwrap_or(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(png: &[u8]) -> GrayImage {
        image::load_from_memory(png).unwrap().into_luma8()
    }

    #[test]
    fn bright_letters_on_dark_ground_are_turned_around() {
        let mut grey = GrayImage::from_pixel(40, 20, Luma([30]));
        grey.put_pixel(5, 5, Luma([230]));
        let prepared = prepare(grey).unwrap();
        let image = read(&prepared.png);
        assert_eq!(image.dimensions(), (140, 80));
        assert_eq!(
            image.get_pixel(0, 0).0,
            [225],
            "the border is like the ground"
        );
        assert_eq!(image.get_pixel(100, 60).0, [225]);
        assert!(image.get_pixel(10 + 16, 10 + 16).0[0] < 60, "the letter");
    }

    #[test]
    fn dark_beside_light_is_noticed() {
        let halves = |share: u32| {
            GrayImage::from_fn(400, 300, |_, y| {
                Luma([if y * 100 < 300 * share { 30 } else { 240 }])
            })
        };
        assert!(is_mixed(&halves(50)) && is_mixed(&halves(20)));
        // A line at the edge, or nothing of it.
        assert!(!is_mixed(&halves(5)) && !is_mixed(&halves(0)) && !is_mixed(&halves(100)));
        assert!(!is_mixed(&GrayImage::new(1, 1)));

        // A letter on each half. The border between the halves disappears.
        let mut page = halves(50);
        page.put_pixel(100, 40, Luma([130]));
        page.put_pixel(100, 260, Luma([130]));
        let page = flat(&page);
        for y in [40, 260] {
            assert!(page.get_pixel(100, y).0[0] < 160);
        }
        let ground = page.as_raw().iter().filter(|value| **value == 255).count();
        assert_eq!(ground, 400 * 300 - 2);
        // Now both letters are black, and what is hardly there is not.
        let mut page = GrayImage::from_pixel(400, 300, Luma([255]));
        page.put_pixel(100, 40, Luma([0]));
        page.put_pixel(100, 260, Luma([195]));
        page.put_pixel(300, 150, Luma([250]));
        let page = even(&page);
        let of = |x, y| page.get_pixel(x, y).0[0];
        assert_eq!((of(100, 40), of(100, 260), of(0, 0)), (0, 0, 255));
        assert!(of(300, 150) > 220);
    }

    #[test]
    fn places_are_those_of_the_original() {
        let prepared = prepare(GrayImage::new(100, 50)).unwrap();
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        assert_eq!(
            prepared.original(area(10, 10, 300, 150)),
            area(0, 0, 100, 50)
        );
        assert_eq!(
            prepared.original(area(40, 70, 31, 29)),
            area(10, 20, 11, 10)
        );
        // In the border, or from a broken line.
        assert_eq!(prepared.original(area(0, 0, 3, 3)), area(0, 0, 1, 1));
        assert_eq!(
            prepared.original(area(9999, 0, u32::MAX, 1)),
            area(99, 0, 1, 1)
        );
    }

    #[test]
    fn a_picture_fits_the_service_and_places_are_found_again() {
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        let small = fit(GrayImage::from_pixel(100, 50, Luma([200])), 4000);
        assert_eq!(small.grey.dimensions(), (220, 120));
        assert_eq!(small.grey.get_pixel(0, 0).0, [200]);
        assert_eq!(small.original(30.0, 50.0, 20.0, 10.5), area(10, 20, 10, 6));
        assert_eq!(small.original(0.0, 0.0, 999.0, 999.0), area(0, 0, 100, 50));
        assert_eq!(small.original(-5.0, 500.0, 1.0, 1.0), area(0, 49, 1, 1));
        let same = fit(GrayImage::new(2000, 1500), 4000);
        assert_eq!(same.grey.dimensions(), (2020, 1520));
        let large = fit(GrayImage::new(5000, 100), 1020);
        assert_eq!(large.grey.dimensions(), (1020, 40));
        assert_eq!(
            large.original(110.0, 10.0, 100.0, 20.0),
            area(500, 0, 500, 100)
        );
        assert_eq!(
            fit(GrayImage::new(5000, 1), 1020).grey.dimensions(),
            (1020, 21)
        );
    }

    #[test]
    fn large_pictures_grow_less() {
        assert_eq!(scale(800, 600), 3);
        assert_eq!(scale(2560, 1440), 2);
        assert_eq!(scale(3840, 2160), 2);
        assert_eq!(scale(7680, 2160), 1);
        assert_eq!(scale(20000, 20), 1, "it would be too long");
        assert!(prepare(GrayImage::new(40_000, 1)).is_err());
    }
}
