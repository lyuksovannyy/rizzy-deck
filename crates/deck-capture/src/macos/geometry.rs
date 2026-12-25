//! The arithmetic of the macOS backend. It needs no macOS, so its tests run everywhere.

use crate::convert::Crop;
use crate::source::{CameraEncoding, FrameRate, Size};

/// A rectangle in points or pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// The area shared with another rectangle.
    fn overlap(self, other: Rect) -> f64 {
        let side = |a: f64, a_len: f64, b: f64, b_len: f64| {
            ((a + a_len).min(b + b_len) - a.max(b)).max(0.0)
        };
        side(self.x, self.width, other.x, other.width)
            * side(self.y, self.height, other.y, other.height)
    }

    /// The size after scaling, in whole pixels.
    pub(crate) fn pixels(self, scale: f64) -> Size {
        // A float cast saturates, and turns NaN into 0.
        let side = |value: f64| (value * scale).round() as u32;
        Size::new(side(self.width), side(self.height))
    }
}

/// Where ScreenCaptureKit has put the source inside of a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Placement {
    /// The part of the frame that shows the source, in points.
    pub content: Rect,
    /// How much the source was scaled to fit into the frame.
    pub content_scale: f64,
    /// Pixels per point.
    pub scale_factor: f64,
}

impl Placement {
    /// The part of the frame that shows the source, in pixels.
    pub(crate) fn crop(&self) -> Crop {
        Crop {
            x: (self.content.x * self.scale_factor).round() as u32,
            y: (self.content.y * self.scale_factor).round() as u32,
            size: self.content.pixels(self.scale_factor),
        }
    }

    /// The size the source would have without scaling, in pixels. `None` if macOS says nonsense.
    pub(crate) fn native(&self) -> Option<Size> {
        (self.content_scale > 0.0)
            .then(|| self.content.pixels(self.scale_factor / self.content_scale))
            .filter(|size| size.width > 0 && size.height > 0)
    }
}

/// Pixels per point of a display. The longer sides are compared, so that it does not matter
/// whether both sizes take the rotation of the display into account.
pub(crate) fn display_scale(points: Rect, mode: Size) -> f64 {
    let scale = f64::from(mode.width.max(mode.height)) / points.width.max(points.height);
    if scale.is_finite() && scale >= 1.0 {
        scale
    } else {
        1.0
    }
}

/// Pixels per point of the display that shows most of a window.
pub(crate) fn window_scale(window: Rect, displays: &[(Rect, f64)]) -> f64 {
    displays
        .iter()
        .max_by(|a, b| window.overlap(a.0).total_cmp(&window.overlap(b.0)))
        .map_or(1.0, |(_, scale)| *scale)
}

/// Names for displays that survive a restart, unlike their numbers: vendor, model and serial
/// number. Equal displays without serial numbers are counted.
pub(crate) fn display_names(displays: &[[u32; 3]]) -> Vec<String> {
    displays
        .iter()
        .enumerate()
        .map(|(index, display)| {
            let [vendor, model, serial] = display;
            let same = displays[..index]
                .iter()
                .filter(|other| *other == display)
                .count();
            match same {
                0 => format!("{vendor:x}-{model:x}-{serial:x}"),
                _ => format!("{vendor:x}-{model:x}-{serial:x}-{}", same + 1),
            }
        })
        .collect()
}

/// The encoding behind a four-character code of Core Media.
pub(crate) fn encoding(code: u32) -> CameraEncoding {
    match &code.to_be_bytes() {
        b"420v" | b"420f" => CameraEncoding::Nv12,
        b"yuvs" | b"yuvf" => CameraEncoding::Yuyv,
        b"2vuy" => CameraEncoding::Uyvy,
        b"dmb1" | b"mjpg" | b"jpeg" => CameraEncoding::Mjpeg,
        b"y420" => CameraEncoding::I420,
        b"BGRA" => CameraEncoding::Bgra,
        b"RGBA" => CameraEncoding::Rgba,
        b"24BG" => CameraEncoding::Bgr,
        // Up to Mac OS X times, pixel formats were small numbers.
        [0, 0, 0, 24] => CameraEncoding::Rgb,
        [0, 0, 0, 40] => CameraEncoding::Gray,
        other => CameraEncoding::Other(String::from_utf8_lossy(other).trim().to_owned()),
    }
}

/// The rate for a frame duration of `value / timescale` seconds.
pub(crate) fn rate(value: i64, timescale: i32) -> Option<FrameRate> {
    let den = u32::try_from(value).ok().filter(|value| *value > 0)?;
    let num = u32::try_from(timescale).ok().filter(|scale| *scale > 0)?;
    let (mut a, mut b) = (num, den);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    Some(FrameRate::new(num / a, den / a))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn placement_gives_crop_and_native_size() {
        // An 800x600 point window on a Retina display, halved to fit into an 800x600 pixel frame.
        let placement = Placement {
            content: rect(10.0, 0.0, 400.0, 300.0),
            content_scale: 0.5,
            scale_factor: 2.0,
        };
        let crop = placement.crop();
        assert_eq!((crop.x, crop.y, crop.size), (20, 0, Size::new(800, 600)));
        assert_eq!(placement.native(), Some(Size::new(1600, 1200)));
        for content_scale in [0.0, -1.0, f64::NAN] {
            let broken = Placement {
                content_scale,
                ..placement
            };
            assert_eq!(broken.native(), None);
        }
    }

    #[test]
    fn scales_of_displays_and_windows() {
        let retina = rect(0.0, 0.0, 1512.0, 982.0);
        assert_eq!(display_scale(retina, Size::new(3024, 1964)), 2.0);
        let rotated = rect(1512.0, 0.0, 1080.0, 1920.0);
        assert_eq!(display_scale(rotated, Size::new(1920, 1080)), 1.0);
        assert_eq!(
            display_scale(rect(0.0, 0.0, 0.0, 0.0), Size::default()),
            1.0
        );

        let displays = [(retina, 2.0), (rotated, 1.0)];
        assert_eq!(
            window_scale(rect(1000.0, 0.0, 800.0, 100.0), &displays),
            2.0
        );
        assert_eq!(
            window_scale(rect(1400.0, 0.0, 800.0, 100.0), &displays),
            1.0
        );
        assert_eq!(window_scale(retina, &[]), 1.0);
    }

    #[test]
    fn equal_displays_get_different_names() {
        assert_eq!(
            display_names(&[[0x610, 0xa050, 1], [16, 2, 0], [16, 2, 0]]),
            ["610-a050-1", "10-2-0", "10-2-0-2"]
        );
    }

    #[test]
    fn camera_codes_and_rates() {
        assert_eq!(encoding(u32::from_be_bytes(*b"420v")), CameraEncoding::Nv12);
        assert_eq!(
            encoding(u32::from_be_bytes(*b"avc1")),
            CameraEncoding::Other("avc1".into())
        );
        assert_eq!(rate(1_000_000, 30_000_000), Some(FrameRate::FPS_30));
        assert_eq!(rate(1001, 30000), Some(FrameRate::new(30000, 1001)));
        assert_eq!(rate(0, 600), None);
        assert_eq!(rate(1, -1), None);
    }
}
