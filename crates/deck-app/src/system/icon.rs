//! The application's icon, drawn in the accent color at any size.
//!
//! Two overlapping cards: the back one in outline strength, the front one solid. Drawing it here
//! instead of shipping images lets the tray icon follow the accent.

use deck_core::color::Rgb;

/// Square, straight-alpha RGBA pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    /// Pixels per side.
    pub size: u32,
    /// `size * size * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Draws the icon with `size` pixels per side.
pub fn draw(size: u32, color: Rgb) -> IconImage {
    // In fractions of the side: center x, center y, half width, half height, corner radius.
    const BACK: [f32; 5] = [0.59, 0.41, 0.30, 0.30, 0.10];
    const FRONT: [f32; 5] = [0.39, 0.61, 0.30, 0.30, 0.10];
    const GAP: f32 = 0.055;
    const BACK_ALPHA: f32 = 0.5;

    let side = size as f32;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let point = [(x as f32 + 0.5) / side, (y as f32 + 0.5) / side];
            // Half a pixel to each side of the edge gives smooth edges.
            let coverage = |shape: [f32; 5], grow: f32| {
                (0.5 - (distance(point, shape) - grow) * side).clamp(0.0, 1.0)
            };
            let front = coverage(FRONT, 0.0);
            let back = coverage(BACK, 0.0) * (1.0 - coverage(FRONT, GAP)) * BACK_ALPHA;
            let alpha = front + back * (1.0 - front);
            rgba.extend([color.r, color.g, color.b, (alpha * 255.0).round() as u8]);
        }
    }
    IconImage { size, rgba }
}

/// The signed distance from `point` to a rounded rectangle, negative inside.
fn distance([x, y]: [f32; 2], [cx, cy, half_w, half_h, radius]: [f32; 5]) -> f32 {
    let dx = (x - cx).abs() - (half_w - radius);
    let dy = (y - cy).abs() - (half_h - radius);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_two_cards_on_a_transparent_background() {
        let icon = draw(32, Rgb::new(10, 200, 30));
        let alpha = |x: usize, y: usize| icon.rgba[(y * 32 + x) * 4 + 3];
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        assert_eq!(&icon.rgba[..3], [10, 200, 30]);
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(31, 31), 0);
        assert_eq!(alpha(12, 20), 255, "the front card");
        assert_eq!(alpha(25, 8), 128, "the back card");
    }
}
