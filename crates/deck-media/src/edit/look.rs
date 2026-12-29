//! Brightness, contrast and saturation. They do the same as those of recordings, but on red, green and blue, so that a
//! picture without them keeps each of its pixels.

use image::RgbaImage;
use serde::{Deserialize, Serialize};
use std::num::NonZero;
use std::thread::available_parallelism;

/// How much the brightness changes at most: gray becomes black or white.
const BRIGHTEST: f32 = 0.5;
/// What red, green and blue add to how light something is, as in the videos of today.
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
/// Fewer pixels than this are not worth a thread.
const FEW: usize = 1 << 18;

/// Light and colors. Each is 0 for no change, and from -1 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Darker or lighter.
    pub brightness: f32,
    /// Flat gray, or twice as far away from it.
    pub contrast: f32,
    /// Without colors, or with twice as much of them.
    pub saturation: f32,
}

impl Look {
    /// Whether it changes nothing.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// Changes a picture.
    pub(super) fn apply(&self, picture: &mut RgbaImage) {
        // What is no number changes nothing.
        let within = |value: f32| match value.is_finite() {
            true => value.clamp(-1.0, 1.0),
            false => 0.0,
        };
        let contrast = 1.0 + within(self.contrast);
        let saturation = 1.0 + within(self.saturation);
        let light = within(self.brightness) * BRIGHTEST;
        if contrast == 1.0 && saturation == 1.0 && light == 0.0 {
            return;
        }
        let offset = (0.5 * (1.0 - contrast) + light) * 255.0;
        let change = |pixels: &mut [[u8; 4]]| {
            for [r, g, b, _] in pixels {
                let toned = [*r, *g, *b].map(|value| f32::from(value) * contrast + offset);
                let gray = toned[0] * LUMA[0] + toned[1] * LUMA[1] + toned[2] * LUMA[2];
                // The cast keeps it between 0 and 255.
                let new = toned.map(|value| (gray + (value - gray) * saturation + 0.5) as u8);
                [*r, *g, *b] = new;
            }
        };
        let pixels = picture.as_chunks_mut::<4>().0;
        let threads = available_parallelism().map_or(1, NonZero::get);
        let share = pixels.len().div_ceil(threads).max(FEW);
        std::thread::scope(|scope| {
            for part in pixels.chunks_mut(share) {
                scope.spawn(move || change(part));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn after(look: Look, pixel: [u8; 4]) -> [u8; 4] {
        let mut picture = RgbaImage::from_pixel(3, 2, Rgba(pixel));
        look.apply(&mut picture);
        picture.get_pixel(2, 1).0
    }

    #[test]
    fn each_does_what_its_name_says() {
        let look = |brightness, contrast, saturation| Look {
            brightness,
            contrast,
            saturation,
        };
        let pixel = [200, 100, 50, 77];
        assert_eq!(after(look(0.0, 0.0, 0.0), pixel), pixel);
        assert_eq!(
            after(look(1.0, 0.0, 0.0), [128, 128, 128, 9])[..3],
            [255; 3]
        );
        assert_eq!(after(look(-1.0, 0.0, 0.0), [127, 127, 127, 9])[..3], [0; 3]);
        assert_eq!(after(look(0.0, -1.0, 0.0), pixel), [128, 128, 128, 77]);
        let [r, g, b, alpha] = after(look(0.0, 0.0, -1.0), pixel);
        assert!(r == g && g == b && alpha == 77);
        let [r, g, b, _] = after(look(0.0, 0.0, 0.5), pixel);
        assert!(r > 200 && g < 100 && b < 50);
        let [r, _, b, _] = after(look(0.0, 0.5, 0.0), pixel);
        assert!(r > 230 && b < 20);
        assert_eq!(after(look(f32::NAN, f32::INFINITY, 0.0), pixel), pixel);
    }
}
