//! What part of a picture somebody drew a rectangle over.
//!
//! The picture is drawn fitted into the window. A point maps through the rectangle it was drawn in,
//! each axis on its own, so the scale of the screen never matters.

use crate::Area;

/// A drag that is shorter than this, in the units of the window, was only a click.
pub const LEAST_DRAG: f32 = 4.0;

/// A rectangle in a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drawn {
    /// Distance from the left edge.
    pub x: f32,
    /// Distance from the upper edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Drawn {
    /// The largest place for a picture of this size in the middle of a window of that size.
    pub fn fit(picture: (u32, u32), window: (f32, f32)) -> Self {
        let (picture_width, picture_height) = (picture.0.max(1) as f32, picture.1.max(1) as f32);
        let scale = (window.0 / picture_width).min(window.1 / picture_height);
        let (width, height) = (picture_width * scale, picture_height * scale);
        Self {
            x: (window.0 - width) / 2.0,
            y: (window.1 - height) / 2.0,
            width,
            height,
        }
    }

    /// The pixels between two points of the window, in any order, for a `picture` of this size that
    /// was drawn here. Pixels that are only partly in it count. `None` for a click and for a
    /// rectangle outside the picture.
    pub fn selected(self, picture: (u32, u32), from: (f32, f32), to: (f32, f32)) -> Option<Area> {
        if (from.0 - to.0).abs() < LEAST_DRAG || (from.1 - to.1).abs() < LEAST_DRAG {
            return None;
        }
        let (x, width) = pixels(self.x, self.width, picture.0, from.0, to.0)?;
        let (y, height) = pixels(self.y, self.height, picture.1, from.1, to.1)?;
        Some(Area {
            x,
            y,
            width,
            height,
        })
    }
}

fn pixels(start: f32, length: f32, size: u32, a: f32, b: f32) -> Option<(u32, u32)> {
    // In f64, or the last pixels of a large picture would move.
    let scale = f64::from(size) / f64::from(length);
    let place = |point: f32| (f64::from(point) - f64::from(start)) * scale;
    // An edge that is meant to be between two pixels is not exactly there.
    const SLACK: f64 = 0.01;
    let first = (place(a.min(b)) + SLACK).floor().max(0.0) as u32;
    let end = (place(a.max(b)) - SLACK).ceil().clamp(0.0, f64::from(size)) as u32;
    (end > first).then(|| (first, end - first))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: u32, y: u32, width: u32, height: u32) -> Option<Area> {
        Some(Area {
            x,
            y,
            width,
            height,
        })
    }

    #[test]
    fn a_picture_of_the_whole_screen_maps_at_every_scale() {
        let picture = (2560, 1440);
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let drawn = Drawn::fit(picture, (2560.0 / scale, 1440.0 / scale));
            let point = |x: f32, y: f32| (x / scale, y / scale);
            // Drawn upwards and to the left.
            let selected = drawn.selected(picture, point(400.0, 300.0), point(100.0, 200.0));
            assert_eq!(selected, area(100, 200, 300, 100), "{scale}");
            let all = drawn.selected(picture, (-50.0, -50.0), (9999.0, 9999.0));
            assert_eq!(all, area(0, 0, 2560, 1440), "{scale}");
        }
    }

    #[test]
    fn a_picture_of_another_shape_has_bars() {
        // Two screens in a window on one: 1000x250 drawn at y 375.
        let drawn = Drawn::fit((4000, 1000), (1000.0, 1000.0));
        assert_eq!(drawn.y, 375.0);
        let selected = |from, to| drawn.selected((4000, 1000), from, to);
        assert_eq!(
            selected((10.0, 0.0), (20.0, 385.0)),
            area(40, 0, 40, 40),
            "the bar is cut off"
        );
        assert_eq!(selected((10.0, 10.0), (90.0, 300.0)), None, "only the bar");
    }

    #[test]
    fn a_click_selects_nothing() {
        let drawn = Drawn::fit((100, 100), (100.0, 100.0));
        assert_eq!(drawn.selected((100, 100), (5.0, 5.0), (8.0, 90.0)), None);
        assert_eq!(
            drawn.selected((100, 100), (5.0, 5.0), (9.0, 9.0)),
            area(5, 5, 4, 4)
        );
    }
}
