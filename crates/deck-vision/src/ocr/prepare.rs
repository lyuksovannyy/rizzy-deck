//! Making a picture of a screen one that Tesseract reads well: dark letters on light ground, about as
//! large as in a scan of a page.

use super::OcrError;
use crate::Area;
use crate::codes::with_border;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, GrayImage, ImageEncoder as _};

/// The border around the picture: letters at the very edge are missed.
const BORDER: u32 = 10;
/// Tesseract refuses pictures with a side longer than this.
const LONGEST: u32 = 32_767 - 2 * BORDER;

/// A picture for Tesseract.
pub(super) struct Prepared {
    /// The file.
    pub png: Vec<u8>,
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
    // There is more ground than letters.
    let mut ground = median(&grey);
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
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Up)
        .write_image(
            grey.as_raw(),
            grey.width(),
            grey.height(),
            ExtendedColorType::L8,
        )
        .map_err(|error| failed(error.to_string()))?;
    Ok(Prepared { png, scale, size })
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

fn median(grey: &GrayImage) -> u8 {
    let mut counts = [0_u64; 256];
    for value in grey.as_raw() {
        counts[usize::from(*value)] += 1;
    }
    let half = grey.as_raw().len() as u64 / 2;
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
    use image::Luma;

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
    fn large_pictures_grow_less() {
        assert_eq!(scale(800, 600), 3);
        assert_eq!(scale(2560, 1440), 2);
        assert_eq!(scale(3840, 2160), 2);
        assert_eq!(scale(7680, 2160), 1);
        assert_eq!(scale(20000, 20), 1, "it would be too long");
        assert!(prepare(GrayImage::new(40_000, 1)).is_err());
    }
}
