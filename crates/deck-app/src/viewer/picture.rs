//! Where the picture is on the stage, and drawing it there. Everything here is in pixels of the screen, of which a
//! window with a scale has more than its size says.

use crate::services::viewer::Shown;
use deck_media::Turn;
use gpui_kit::*;

/// The smallest and the largest enlargement.
const LEAST: f32 = 0.02;
const MOST: f32 = 32.0;

/// How much larger or smaller one step makes it.
pub(super) const STEP: f32 = 1.25;

/// The side of a square behind something transparent, in pixels of the window.
const SQUARE: f32 = 8.0;

/// A width and a height, or a place.
pub type Pair = (f32, f32);

/// How large the picture is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    /// As large as fits, but not larger than it is.
    Fit,
    /// So many pixels of the screen for each of the picture, along one side.
    At(f32),
}

/// Which part of the picture is seen, and how large.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// How large it is.
    pub zoom: Zoom,
    /// What is in the middle of the stage, as a share of the picture.
    center: Pair,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            zoom: Zoom::Fit,
            center: (0.5, 0.5),
        }
    }
}

/// Where the picture is on the stage. It may be larger than that.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// From the left side of the stage.
    pub left: f32,
    /// From its upper side.
    pub top: f32,
    /// How wide it is there.
    pub width: f32,
    /// How high it is there.
    pub height: f32,
}

fn fit(picture: Pair, stage: Pair) -> f32 {
    let scale = (stage.0 / picture.0).min(stage.1 / picture.1);
    // A stage without a size, as before the first frame, says nothing.
    if scale > 0.0 { scale.min(1.0) } else { 1.0 }
}

impl Placement {
    /// How many pixels of the screen one of the picture gets.
    pub fn scale(&self, picture: Pair, stage: Pair) -> f32 {
        match self.zoom {
            Zoom::Fit => fit(picture, stage),
            Zoom::At(scale) => scale,
        }
    }

    /// Where the picture is. Something larger than the stage leaves no gap at its sides, and something smaller is in
    /// the middle.
    pub fn place(&self, picture: Pair, stage: Pair) -> Place {
        let scale = self.scale(picture, stage);
        let side = |length: f32, center: f32, room: f32| {
            let length = length * scale;
            let start = match length <= room {
                true => (room - length) / 2.0,
                false => (room / 2.0 - center * length).clamp(room - length, 0.0),
            };
            (start, length)
        };
        let (left, width) = side(picture.0, self.center.0, stage.0);
        let (top, height) = side(picture.1, self.center.1, stage.1);
        Place {
            left,
            top,
            width,
            height,
        }
    }

    /// Whether some of the picture is outside of the stage.
    pub fn is_larger(&self, picture: Pair, stage: Pair) -> bool {
        let (is_wider, is_higher) = self.overflows(picture, stage);
        is_wider || is_higher
    }

    /// Whether some of it is outside of the stage at its sides, and above or below it.
    pub fn overflows(&self, picture: Pair, stage: Pair) -> (bool, bool) {
        let Place { width, height, .. } = self.place(picture, stage);
        (width > stage.0 + 0.5, height > stage.1 + 0.5)
    }

    /// Makes it as large as this. What is at the place `around` of the stage stays there, as far as possible.
    pub fn zoom_to(&mut self, zoom: Zoom, around: Pair, picture: Pair, stage: Pair) {
        let before = self.place(picture, stage);
        let share = |at: f32, start: f32, length: f32| ((at - start) / length).clamp(0.0, 1.0);
        let (x, y) = (
            share(around.0, before.left, before.width),
            share(around.1, before.top, before.height),
        );
        let least = LEAST.min(fit(picture, stage));
        self.zoom = match zoom {
            Zoom::Fit => Zoom::Fit,
            Zoom::At(scale) => Zoom::At(scale.clamp(least, MOST)),
        };
        let scale = self.scale(picture, stage);
        let left = around.0 - x * picture.0 * scale;
        let top = around.1 - y * picture.1 * scale;
        self.go_to(left, top, picture, stage);
    }

    /// Makes it larger or smaller by this factor. It stops at its full size on the way.
    pub fn zoom_by(&mut self, factor: f32, around: Pair, picture: Pair, stage: Pair) {
        let before = self.scale(picture, stage);
        let after = before * factor;
        let passes = (before < 0.999 && after > 1.0) || (before > 1.001 && after < 1.0);
        let scale = if passes { 1.0 } else { after };
        self.zoom_to(Zoom::At(scale), around, picture, stage);
    }

    /// Moves it as far as there is something to see.
    pub fn pan(&mut self, by: Pair, picture: Pair, stage: Pair) {
        let place = self.place(picture, stage);
        self.go_to(place.left + by.0, place.top + by.1, picture, stage);
    }

    fn go_to(&mut self, left: f32, top: f32, picture: Pair, stage: Pair) {
        let scale = self.scale(picture, stage);
        let center = |start: f32, length: f32, room: f32| {
            let length = length * scale;
            match length <= room {
                true => 0.5,
                false => (room / 2.0 - start.clamp(room - length, 0.0)) / length,
            }
        };
        self.center = (
            center(left, picture.0, stage.0),
            center(top, picture.1, stage.1),
        );
    }

    /// Keeps the same part in the middle when the picture is turned.
    pub fn turn(&mut self, by: Turn) {
        let quarters = (0..4).find(|quarters| Turn::quarters(*quarters) == by);
        for _ in 0..quarters.unwrap_or(0) {
            self.center = (1.0 - self.center.1, self.center.0);
        }
    }
}

/// The size of a picture in the numbers of this module.
pub fn size_of(shown: &Shown) -> Pair {
    (shown.size.0 as f32, shown.size.1 as f32)
}

/// What is behind something transparent: two colors that take turns.
#[derive(Clone, Copy)]
pub struct Squares {
    pub one: Hsla,
    pub other: Hsla,
}

/// Draws the picture onto the stage, which has these bounds in the window.
pub fn paint(
    shown: &Shown,
    placement: &Placement,
    squares: Squares,
    stage: Bounds<Pixels>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let room = (
        f32::from(stage.size.width) * scale,
        f32::from(stage.size.height) * scale,
    );
    let place = placement.place(size_of(shown), room);
    // One pixel of the picture is one of the screen at full size, and not a part of two.
    let left = (f32::from(stage.origin.x) * scale + place.left).round();
    let top = (f32::from(stage.origin.y) * scale + place.top).round();
    let bounds = |[x, y, right, bottom]: [f32; 4]| {
        let at = |x: f32, y: f32| point(px((left + x) / scale), px((top + y) / scale));
        Bounds::from_corners(at(x, y), at(right, bottom))
    };
    let whole = bounds([0.0, 0.0, place.width, place.height]);
    let clip = ContentMask { bounds: stage };
    window.with_content_mask(Some(clip), |window| {
        if shown.is_transparent {
            let seen = whole.intersect(&stage);
            window.paint_quad(fill(seen, squares.one));
            window.paint_quad(fill(seen, checkerboard(squares.other, SQUARE)));
        }
        let level = shown.level_for(place.width);
        let (x, y) = (
            place.width / level.size.0 as f32,
            place.height / level.size.1 as f32,
        );
        let scaled = |[left, top, right, bottom]: [f32; 4]| {
            bounds([left * x, top * y, right * x, bottom * y])
        };
        for piece in &level.pieces {
            let area = piece.area;
            let mask = scaled(area.drawn(level.size));
            if !mask.intersects(&stage) {
                continue;
            }
            let all = scaled([
                area.x as f32,
                area.y as f32,
                (area.x + area.width) as f32,
                (area.y + area.height) as f32,
            ]);
            // It is cut to its mask, and not drawn as a part, as its shares would be rounded to whole pixels.
            window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                let image = piece.pixels.clone();
                let painted = window.paint_image(all, all, Corners::default(), image, 0, false);
                if let Err(error) = painted {
                    log::warn!("a picture was not drawn: {error:#}");
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    const STAGE: Pair = (800.0, 600.0);
    const WIDE: Pair = (4000.0, 1000.0);

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn it_fits_and_is_never_enlarged_for_that() {
        let placement = Placement::default();
        let place = placement.place(WIDE, STAGE);
        assert_eq!((place.width, place.height), (800.0, 200.0));
        assert_eq!((place.left, place.top), (0.0, 200.0));
        assert!(!placement.is_larger(WIDE, STAGE));
        let place = placement.place((80.0, 60.0), STAGE);
        assert_eq!((place.width, place.left), (80.0, 360.0));
        assert_eq!(placement.scale(WIDE, (0.0, 0.0)), 1.0);
    }

    #[test]
    fn what_is_under_the_pointer_stays_there() {
        let around = (600.0, 300.0);
        let share = |placement: &Placement| {
            let place = placement.place(WIDE, STAGE);
            (
                (around.0 - place.left) / place.width,
                (around.1 - place.top) / place.height,
            )
        };
        let mut placement = Placement::default();
        let before = share(&placement);
        for factor in [2.0, 2.0, 3.7, 0.5] {
            placement.zoom_by(factor, around, WIDE, STAGE);
            let after = share(&placement);
            assert!(
                close(before.0, after.0) && close(before.1, after.1),
                "{placement:?}"
            );
        }
        assert!(placement.is_larger(WIDE, STAGE));
    }

    #[test]
    fn it_stops_at_full_size_and_at_the_ends() {
        let mut placement = Placement::default();
        let middle = (400.0, 300.0);
        for _ in 0..8 {
            placement.zoom_by(STEP, middle, WIDE, STAGE);
        }
        assert_eq!(placement.zoom, Zoom::At(1.0));
        placement.zoom_by(STEP, middle, WIDE, STAGE);
        assert_eq!(placement.zoom, Zoom::At(STEP));
        for _ in 0..40 {
            placement.zoom_by(STEP, middle, WIDE, STAGE);
        }
        assert_eq!(placement.zoom, Zoom::At(MOST));
        for _ in 0..80 {
            placement.zoom_by(1.0 / STEP, middle, WIDE, STAGE);
        }
        assert_eq!(placement.zoom, Zoom::At(LEAST));
        // One that is even smaller when it fits can be made that small.
        let huge = (100_000.0, 10.0);
        placement.zoom_to(Zoom::At(0.0), middle, huge, STAGE);
        assert_eq!(placement.zoom, Zoom::At(0.008));
    }

    #[test]
    fn it_moves_only_as_far_as_there_is_something() {
        let mut placement = Placement::default();
        placement.pan((50.0, 50.0), WIDE, STAGE);
        assert_eq!(placement, Placement::default());
        placement.zoom_to(Zoom::At(1.0), (400.0, 300.0), WIDE, STAGE);
        placement.pan((1e6, -1e6), WIDE, STAGE);
        let place = placement.place(WIDE, STAGE);
        assert!(close(place.left, 0.0) && close(place.top, -400.0));
        // From there it moves at once, and not after going back what was too much.
        placement.pan((-100.0, 0.0), WIDE, STAGE);
        assert!(close(placement.place(WIDE, STAGE).left, -100.0));
    }

    #[test]
    fn a_turn_keeps_what_is_in_the_middle() {
        let mut placement = Placement::default();
        placement.zoom_to(Zoom::At(2.0), (100.0, 300.0), WIDE, STAGE);
        let before = placement.center;
        placement.turn(Turn::quarters(1));
        assert_eq!(placement.center, (1.0 - before.1, before.0));
        placement.turn(Turn::quarters(-1));
        let back = placement.center;
        assert!(close(back.0, before.0) && close(back.1, before.1));
    }
}
