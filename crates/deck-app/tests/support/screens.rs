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
