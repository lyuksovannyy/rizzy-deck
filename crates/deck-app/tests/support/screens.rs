//! Pictures for the made-up screen: codes that are really read, and nothing else.
#![allow(dead_code, reason = "each user needs a part of it")]

use deck_capture::Still;
use deck_core::media::{PixelFormat, VideoFrame};
use std::time::Duration;

/// How many pixels each square of a code has.
const MODULE: usize = 4;
/// Around each code, as readers want it.
const BORDER: usize = 4 * MODULE;

/// A screen with these codes beside each other, on white.
pub fn with_codes(texts: &[&str]) -> Still {
    let codes: Vec<(usize, Vec<bool>)> = (texts.iter())
        .map(|text| {
            let code = qrcode::QrCode::new(text).unwrap();
            let dark = code.to_colors().into_iter();
            let dark = dark.map(|color| color == qrcode::Color::Dark);
            (code.width(), dark.collect())
        })
        .collect();
    let side = |modules: usize| modules * MODULE + 2 * BORDER;
    let width: usize = codes.iter().map(|(modules, _)| side(*modules)).sum();
    let height = codes.iter().map(|(modules, _)| side(*modules)).max();
    let (width, height) = (width.max(160), height.unwrap_or(120));
    let mut pixels = vec![255; width * height * 4];
    let mut left = 0;
    for (modules, dark) in codes {
        for (at, _) in dark.iter().enumerate().filter(|(_, dark)| **dark) {
            let (column, row) = (at % modules, at / modules);
            for y in 0..MODULE {
                let y = BORDER + row * MODULE + y;
                let x = left + BORDER + column * MODULE;
                let start = (y * width + x) * 4;
                for pixel in pixels[start..start + MODULE * 4].as_chunks_mut::<4>().0 {
                    *pixel = [0, 0, 0, 255];
                }
            }
        }
        left += side(modules);
    }
    let format = PixelFormat::Bgra8;
    let frame = VideoFrame::packed(width as u32, height as u32, format, pixels, Duration::ZERO);
    Still::of_screen(frame.unwrap(), None)
}

/// The same, as if the desktop's own tool had been used, so that no window opens to select in.
pub fn selected(texts: &[&str]) -> Still {
    Still {
        is_area: true,
        ..with_codes(texts)
    }
}

/// One of the barcodes that `deck-vision` is tested with, by the name of its file.
pub fn with_barcode(name: &str) -> Still {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../deck-vision/tests/fixtures");
    let file = std::path::Path::new(folder).join(format!("{name}.png"));
    let picture = deck_vision::picture::Picture::open(&file).unwrap();
    // The lines are one pixel wide in it.
    const SCALE: usize = 3;
    let mut pixels = Vec::new();
    for row in picture.frame().rows(0) {
        let row: Vec<u8> = (row.as_chunks::<4>().0.iter())
            .flat_map(|pixel| [*pixel; SCALE])
            .flatten()
            .collect();
        pixels.extend(row.repeat(SCALE));
    }
    let side = |side: u32| side * SCALE as u32;
    let (width, height) = (side(picture.width()), side(picture.height()));
    let frame = VideoFrame::packed(width, height, PixelFormat::Bgra8, pixels, Duration::ZERO);
    Still {
        is_area: true,
        ..Still::of_screen(frame.unwrap(), None)
    }
}

/// The picture as a PNG file, as it is copied.
pub fn png(still: &Still) -> Vec<u8> {
    let frame = &still.frame;
    // Black and white, so the order of the colors makes no difference.
    let pixels: Vec<u8> = frame.rows(0).flatten().copied().collect();
    let image = image::RgbaImage::from_raw(frame.width(), frame.height(), pixels).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}
