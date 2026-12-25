//! Pictures made here: the placeholder of an idle camera, and a moving test pattern whose frames can
//! be recognized again on the other side of a camera.

use deck_core::color::Rgb;
use deck_core::media::{PixelFormat, VideoFrame};
use std::time::Duration;

/// What a camera shows while nobody sends it frames: a crossed-out camera on dark gray.
///
/// Zero lengths count as one.
pub fn placeholder(width: u32, height: u32) -> VideoFrame {
    const BACKGROUND: Rgb = Rgb::new(24, 25, 28);
    const SYMBOL: Rgb = Rgb::new(120, 124, 132);
    // The symbol is drawn in units of a hundredth of the shorter side.
    let unit = f64::from(width.min(height).max(1)) / 100.0;
    let center = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    draw(width, height, |x, y| {
        let (x, y) = ((x - center.0) / unit, (y - center.1) / unit);
        let body = rounded_box(x + 4.0, y, 14.0, 10.0, 3.0);
        // The lens hood: a wedge that opens to the right.
        let hood = (x - 21.0)
            .max(12.0 - x)
            .max(y.abs() - 3.0 - (x - 12.0) * 0.5);
        // A stroke across it all, with a gap around it.
        let along = ((x + y) / 2.0).clamp(-17.0, 17.0);
        let stroke = (x - along).hypot(y - along);
        let distance = body.min(hood).max(4.0 - stroke).min(stroke - 1.4);
        let coverage = (0.5 - distance * unit).clamp(0.0, 1.0);
        BACKGROUND.mix(SYMBOL, coverage)
    })
}

/// Distance to a box around the origin, negative inside.
fn rounded_box(x: f64, y: f64, half_width: f64, half_height: f64, radius: f64) -> f64 {
    let (x, y) = (
        x.abs() - half_width + radius,
        y.abs() - half_height + radius,
    );
    x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius
}

fn draw(width: u32, height: u32, color: impl Fn(f64, f64) -> Rgb) -> VideoFrame {
    let (width, height) = (width.max(1), height.max(1));
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let Rgb { r, g, b } = color(f64::from(x) + 0.5, f64::from(y) + 0.5);
            data.extend([b, g, r, 255]);
        }
    }
    opaque(width, height, data, Duration::ZERO)
}

fn opaque(width: u32, height: u32, data: Vec<u8>, pts: Duration) -> VideoFrame {
    match VideoFrame::packed(width, height, PixelFormat::Bgra8, data, pts) {
        Ok(frame) => frame,
        // The callers pass exactly `width * height` pixels, with neither being zero.
        Err(error) => unreachable!("a picture made here is valid: {error}"),
    }
}

/// Color bars with a moving block, and the number of the frame written into the picture.
///
/// From top to bottom: eight 75 % bars ([`Self::BARS`]) over three quarters of the height, a white
/// block that crosses the picture every four seconds at 30 frames per second, and
/// [`Self::NUMBER_BITS`] black or white cells that hold the frame number, highest bit first.
/// [`Self::read_number`] reads it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestPattern {
    /// Width in pixels, at least 64.
    width: u32,
    /// Height in pixels, at least 32.
    height: u32,
}

impl TestPattern {
    /// The colors of the bars from left to right.
    pub const BARS: [Rgb; 8] = [
        Rgb::from_u32(0xbfbfbf),
        Rgb::from_u32(0xbfbf00),
        Rgb::from_u32(0x00bfbf),
        Rgb::from_u32(0x00bf00),
        Rgb::from_u32(0xbf00bf),
        Rgb::from_u32(0xbf0000),
        Rgb::from_u32(0x0000bf),
        Rgb::from_u32(0x000000),
    ];
    /// How many bits of the frame number the picture holds.
    pub const NUMBER_BITS: u32 = 16;
    /// Frames the block takes to cross the picture.
    const PERIOD: u32 = 120;

    /// A pattern of at least 64 by 32 pixels.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width: width.max(64),
            height: height.max(32),
        }
    }

    /// Row in the middle of the bars, for checking their colors.
    pub fn bar_row(self) -> u32 {
        self.height * 3 / 8
    }

    /// Row in the middle of the frame number.
    pub fn number_row(self) -> u32 {
        self.height * 15 / 16
    }

    /// Column in the middle of the `index`th of `count` equal cells, for bars and number bits.
    pub fn cell_column(self, index: u32, count: u32) -> u32 {
        self.width * (index * 2 + 1) / (count * 2)
    }

    /// The picture for frame `number`.
    pub fn frame(self, number: u32, pts: Duration) -> VideoFrame {
        const WHITE: [u8; 4] = [255; 4];
        const BLACK: [u8; 4] = [0, 0, 0, 255];
        let width = self.width;
        let row = |color: &dyn Fn(u32) -> [u8; 4]| (0..width).flat_map(color).collect::<Vec<u8>>();
        let bars = row(&|x| {
            let Rgb { r, g, b } = Self::BARS[(x * 8 / width) as usize];
            [b, g, r, 255]
        });
        let side = self.height / 8;
        let left = number % Self::PERIOD * (width - side.min(width)) / Self::PERIOD;
        let block = row(&|x| {
            if (left..left + side).contains(&x) {
                WHITE
            } else {
                BLACK
            }
        });
        let bits = row(&|x| {
            let bit = Self::NUMBER_BITS - 1 - x * Self::NUMBER_BITS / width;
            if number >> bit & 1 == 1 { WHITE } else { BLACK }
        });
        let mut data = Vec::with_capacity(width as usize * self.height as usize * 4);
        for y in 0..self.height {
            data.extend_from_slice(if y < self.height * 3 / 4 {
                &bars
            } else if y < self.height * 7 / 8 {
                &block
            } else {
                &bits
            });
        }
        opaque(width, self.height, data, pts)
    }

    /// The number of the frame, modulo two to the [`Self::NUMBER_BITS`], from the brightness of the
    /// picture at a column and a row. The picture may have been scaled: ask a pattern of its size.
    pub fn read_number(self, brightness: impl Fn(u32, u32) -> u8) -> u32 {
        (0..Self::NUMBER_BITS).fold(0, |number, bit| {
            let value = brightness(self.cell_column(bit, Self::NUMBER_BITS), self.number_row());
            number << 1 | u32::from(value >= 128)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Converter, Fit, OutputFormat};

    #[test]
    fn the_number_survives_conversion_and_scaling() {
        let (source, target) = (TestPattern::new(1280, 720), TestPattern::new(640, 360));
        let mut converter = Converter::new(640, 360, Fit::Contain);
        let mut out = Vec::new();
        for number in [0, 1, 119, 0x5a5a, 0xffff] {
            let frame = source.frame(number, Duration::ZERO);
            converter
                .convert(&frame, OutputFormat::Yuyv, &mut out)
                .unwrap();
            let read = target.read_number(|x, y| out[((y * 640 + x) * 2) as usize]);
            assert_eq!(read, number);
        }
    }

    #[test]
    fn the_block_moves_and_stays_inside() {
        let pattern = TestPattern::new(320, 180);
        let left = |number| {
            let frame = pattern.frame(number, Duration::ZERO);
            let row = frame.rows(0).nth(180 * 13 / 16).unwrap().to_vec();
            let white = row.as_chunks::<4>().0.iter().map(|pixel| pixel[0] == 255);
            assert_eq!(white.clone().filter(|white| *white).count(), 180 / 8);
            white.clone().position(|white| white).unwrap()
        };
        assert_eq!(left(0), 0);
        assert!(left(60) > left(30));
        assert!(left(119) + 180 / 8 <= 320);
    }

    #[test]
    fn the_placeholder_has_a_symbol_in_the_middle() {
        for (width, height) in [(1, 1), (640, 360), (360, 640)] {
            let frame = placeholder(width, height);
            assert_eq!((frame.width(), frame.height()), (width, height));
        }
        let frame = placeholder(640, 360);
        let pixel = |x: usize, y: usize| frame.data()[(y * 640 + x) * 4 + 1];
        assert_eq!(pixel(2, 2), 25);
        assert_eq!(pixel(320, 180), 124);
    }
}
