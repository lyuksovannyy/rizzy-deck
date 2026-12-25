//! Draws the icon of the macOS app: the cards of the tray icon in the default accent on a dark tile.
//! Run it again when the icon changes.
//!
//! ```sh
//! cargo run -p rizzy-deck --example macos_icon -- packaging/macos/AppIcon.icns
//! ```

use deck_core::accent::Accent;
use deck_core::color::Rgb;
use image::{ImageFormat, Rgba, RgbaImage};
use rizzy_deck::system::icon::draw;
use std::error::Error;
use std::io::Cursor;

/// The top and the bottom of the tile.
const TILE: [Rgb; 2] = [Rgb::new(44, 46, 52), Rgb::new(20, 21, 25)];

/// The types of the pictures in the file, by their size in pixels.
const TYPES: [(&[u8; 4], u32); 8] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
];

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args_os()
        .nth(1)
        .unwrap_or_else(|| "packaging/macos/AppIcon.icns".into());
    let mut pictures = Vec::new();
    for (kind, size) in TYPES {
        let mut png = Vec::new();
        picture(size).write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        pictures.extend_from_slice(kind);
        pictures.extend((png.len() as u32 + 8).to_be_bytes());
        pictures.extend(png);
    }
    let mut file = b"icns".to_vec();
    file.extend((pictures.len() as u32 + 8).to_be_bytes());
    file.extend(pictures);
    std::fs::write(&out, file)?;
    println!("{}", out.display());
    Ok(())
}

fn picture(size: u32) -> RgbaImage {
    // Apple's grid: a tile of 824 with corners of 185 in a picture of 1024.
    let side = size as f32;
    let (half, radius) = (side * 412.0 / 1024.0, side * 185.0 / 1024.0);
    let glyph_size = (side * 0.52).round() as u32;
    let glyph = draw(glyph_size, Accent::default().color(true));
    let margin = (size - glyph_size) / 2;
    RgbaImage::from_fn(size, size, |x, y| {
        let from_center = |at: u32| (at as f32 + 0.5 - side / 2.0).abs() - (half - radius);
        let (dx, dy) = (from_center(x), from_center(y));
        let distance = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
        let coverage = (0.5 - distance).clamp(0.0, 1.0);
        let mut color = TILE[0].mix(TILE[1], f64::from(y) / f64::from(size));
        if let (Some(x), Some(y)) = (x.checked_sub(margin), y.checked_sub(margin))
            && x < glyph_size
            && y < glyph_size
        {
            let at = ((y * glyph_size + x) * 4) as usize;
            let of = &glyph.rgba[at..at + 4];
            color = color.mix(Rgb::new(of[0], of[1], of[2]), f64::from(of[3]) / 255.0);
        }
        Rgba([color.r, color.g, color.b, (coverage * 255.0).round() as u8])
    })
}
