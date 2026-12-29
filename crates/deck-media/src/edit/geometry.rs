//! Turning, flipping, straightening, cropping and resizing a picture, as numbers.
//!
//! A crop is in the pixels of the *frame*: the original after its turn and its flip. When it is straightened, it turns
//! by that angle around the middle of the frame, and the crop stays level.

use crate::levels::{Area, Turn};
use serde::{Deserialize, Serialize};

/// The farthest that a picture is straightened, in degrees.
pub const MOST_STRAIGHTEN: f32 = 45.0;
/// The longest side of a picture that is made, in pixels. WebP ends there.
pub const MOST_SIDE: u32 = 16_383;

/// Which part of a picture is seen, and how.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    /// How far it is turned. This comes first.
    pub turn: Turn,
    /// Whether left and right change places after that.
    pub is_flipped: bool,
    /// How far it is turned clockwise besides, in degrees.
    pub straighten: f32,
    /// What is left of it. `None` for as much as there is without empty corners.
    pub crop: Option<Area>,
    /// The size of the new picture, if that is not the one of the crop.
    pub size: Option<(u32, u32)>,
}

type Pair = (f64, f64);

/// Where the places of one picture are in another one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    /// What one step to the right becomes.
    across: Pair,
    /// What one step down becomes.
    down: Pair,
    /// Where the upper left corner goes.
    start: Pair,
}

impl Affine {
    /// Everything stays where it is.
    pub const NONE: Self = Self {
        across: (1.0, 0.0),
        down: (0.0, 1.0),
        start: (0.0, 0.0),
    };

    /// Where this place goes.
    pub fn at(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let (x, y) = self.apply((x.into(), y.into()));
        (x as f32, y as f32)
    }

    /// Where a way of this length and direction leads, wherever it begins.
    pub fn along(&self, (x, y): (f32, f32)) -> (f32, f32) {
        let (x, y) = (f64::from(x), f64::from(y));
        (
            (self.across.0 * x + self.down.0 * y) as f32,
            (self.across.1 * x + self.down.1 * y) as f32,
        )
    }

    /// How much larger things become, or smaller.
    pub fn scale(&self) -> f32 {
        self.size().abs().sqrt() as f32
    }

    /// The way back.
    pub fn back(&self) -> Self {
        let size = self.size();
        let size = if size == 0.0 { 1.0 } else { size };
        let (a, b, c, d) = (self.across.0, self.across.1, self.down.0, self.down.1);
        let back = Self {
            across: (d / size, -b / size),
            down: (-c / size, a / size),
            start: (0.0, 0.0),
        };
        let (x, y) = back.apply(self.start);
        Self {
            start: (-x, -y),
            ..back
        }
    }

    /// The same with everything this much larger afterwards, and then moved.
    pub fn then(&self, (x, y): (f32, f32), by: (f32, f32)) -> Self {
        let (x, y) = (f64::from(x), f64::from(y));
        let larger = |(across, down): Pair| (across * x, down * y);
        let start = larger(self.start);
        Self {
            across: larger(self.across),
            down: larger(self.down),
            start: (start.0 + f64::from(by.0), start.1 + f64::from(by.1)),
        }
    }

    fn apply(&self, (x, y): Pair) -> Pair {
        (
            self.across.0 * x + self.down.0 * y + self.start.0,
            self.across.1 * x + self.down.1 * y + self.start.1,
        )
    }

    fn size(&self) -> f64 {
        self.across.0 * self.down.1 - self.across.1 * self.down.0
    }

    /// The one that takes the three corners there.
    fn of(place: impl Fn(Pair) -> Pair) -> Self {
        let start = place((0.0, 0.0));
        let way = |to: Pair| (to.0 - start.0, to.1 - start.1);
        Self {
            across: way(place((1.0, 0.0))),
            down: way(place((0.0, 1.0))),
            start,
        }
    }
}

impl Geometry {
    /// The size of the original after the turn.
    pub fn frame(&self, original: (u32, u32)) -> (u32, u32) {
        self.turn.size(original)
    }

    /// The angle, within its limits.
    pub(super) fn angle(&self) -> f32 {
        match self.straighten.is_finite() {
            true => self.straighten.clamp(-MOST_STRAIGHTEN, MOST_STRAIGHTEN),
            false => 0.0,
        }
    }

    /// The part of the frame that is left. It has no empty corners, whatever the numbers say.
    pub fn area(&self, original: (u32, u32)) -> Area {
        let frame = self.frame(original);
        let whole = Area {
            x: 0,
            y: 0,
            width: frame.0,
            height: frame.1,
        };
        self.within(self.crop.unwrap_or(whole), frame)
    }

    /// The size of the new picture.
    pub fn size(&self, original: (u32, u32)) -> (u32, u32) {
        let area = self.area(original);
        let (width, height) = self.size.unwrap_or((area.width, area.height));
        // An old picture may be longer, and stays so without a wish.
        let most = |side: u32| MOST_SIDE.max(side);
        (
            width.clamp(1, most(area.width)),
            height.clamp(1, most(area.height)),
        )
    }

    /// Turns what is seen now by so many quarters.
    pub fn turn(&mut self, by: Turn, original: (u32, u32)) {
        let frame = self.frame(original);
        self.crop = self.crop.map(|crop| crop.turned(by, frame));
        self.size = self.size.map(|size| by.size(size));
        // A flipped picture is flipped at the end, and turning it before that goes the other way.
        self.turn = self.turn.then(if self.is_flipped { by.back() } else { by });
    }

    /// Lets left and right of what is seen now change places.
    pub fn flip(&mut self, original: (u32, u32)) {
        let frame = self.frame(original);
        self.crop = self.crop.map(|crop| Area {
            x: frame.0.saturating_sub(crop.x.saturating_add(crop.width)),
            ..crop
        });
        self.is_flipped = !self.is_flipped;
        self.straighten = -self.straighten;
    }

    /// Leaves this part of the frame. The new picture stays as much smaller or larger as it was.
    pub fn set_crop(&mut self, crop: Option<Area>, original: (u32, u32)) {
        self.change(original, |this| {
            let frame = this.frame(original);
            this.crop = crop.map(|crop| this.within(crop, frame));
            if this.crop.is_some_and(|it| (it.width, it.height) == frame) {
                this.crop = None;
            }
        });
    }

    /// Straightens the picture by so many degrees. The crop gets smaller where it would have empty corners.
    pub fn set_straighten(&mut self, degrees: f32, original: (u32, u32)) {
        self.change(original, |this| {
            this.straighten = degrees;
            this.straighten = this.angle();
            let frame = this.frame(original);
            this.crop = this.crop.map(|crop| this.within(crop, frame));
        });
    }

    /// Gives the new picture a size of its own.
    pub fn set_size(&mut self, (width, height): (u32, u32), original: (u32, u32)) {
        let area = self.area(original);
        self.size = Some((width, height));
        // Within its limits.
        self.size = Some(self.size(original)).filter(|size| *size != (area.width, area.height));
    }

    fn change(&mut self, original: (u32, u32), change: impl FnOnce(&mut Self)) {
        let before = self.area(original);
        change(self);
        let after = self.area(original);
        self.size = self.size.map(|(width, height)| {
            let side = |size: u32, before: u32, after: u32| {
                let share = f64::from(size) / f64::from(before.max(1));
                (f64::from(after) * share).round().max(1.0) as u32
            };
            (
                side(width, before.width, after.width),
                side(height, before.height, after.height),
            )
        });
    }

    /// Where the places of the original are in the frame, or in the new picture. That has its [size](Self::size).
    pub fn places(&self, original: (u32, u32), is_frame: bool) -> Affine {
        let frame = self.frame(original);
        let (width, height) = (f64::from(original.0), f64::from(original.1));
        let middle = (f64::from(frame.0) / 2.0, f64::from(frame.1) / 2.0);
        let (sin, cos) = f64::from(self.angle()).to_radians().sin_cos();
        let (area, size) = (self.area(original), self.size(original));
        Affine::of(|(x, y)| {
            let (x, y) = match u8::from(self.turn) {
                1 => (height - y, x),
                2 => (width - x, height - y),
                3 => (y, width - x),
                _ => (x, y),
            };
            let x = if self.is_flipped {
                f64::from(frame.0) - x
            } else {
                x
            };
            let (x, y) = (x - middle.0, y - middle.1);
            let (x, y) = (middle.0 + x * cos - y * sin, middle.1 + x * sin + y * cos);
            if is_frame {
                return (x, y);
            }
            (
                (x - f64::from(area.x)) * f64::from(size.0) / f64::from(area.width),
                (y - f64::from(area.y)) * f64::from(size.1) / f64::from(area.height),
            )
        })
    }

    /// Where a place of the frame is in the picture before it was straightened.
    pub(super) fn unstraightened(&self, (x, y): Pair, frame: (u32, u32)) -> Pair {
        let middle = (f64::from(frame.0) / 2.0, f64::from(frame.1) / 2.0);
        let (sin, cos) = f64::from(self.angle()).to_radians().sin_cos();
        let (x, y) = (x - middle.0, y - middle.1);
        (middle.0 + x * cos + y * sin, middle.1 - x * sin + y * cos)
    }

    /// Whether there is something of the picture at a place of the frame.
    fn has(&self, at: Pair, frame: (u32, u32)) -> bool {
        const NEAR: f64 = 1e-6;
        let (x, y) = self.unstraightened(at, frame);
        let is_in = |at: f64, side: u32| at >= -NEAR && at <= f64::from(side) + NEAR;
        is_in(x, frame.0) && is_in(y, frame.1)
    }

    /// The part of `area` that has no empty corners and is of the same shape, as large as possible.
    fn within(&self, area: Area, frame: (u32, u32)) -> Area {
        let side = |start: u32, length: u32, whole: u32| {
            let start = start.min(whole.saturating_sub(1));
            (start, length.clamp(1, (whole - start).max(1)))
        };
        let (x, width) = side(area.x, area.width, frame.0);
        let (y, height) = side(area.y, area.height, frame.1);
        let area = Area {
            x,
            y,
            width,
            height,
        };
        if self.angle() == 0.0 {
            return area;
        }
        let half = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        let center = (f64::from(x) + half.0, f64::from(y) + half.1);
        let middle = (f64::from(frame.0) / 2.0, f64::from(frame.1) / 2.0);
        let is_whole = |center: Pair, share: f64| {
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
            corners.into_iter().all(|(x, y)| {
                let at = (center.0 + x * half.0 * share, center.1 + y * half.1 * share);
                self.has(at, frame)
            })
        };
        if is_whole(center, 1.0) {
            return area;
        }
        // One whose middle is in an empty corner comes in as far as it has to for a tenth of its size.
        let toward = |share: f64| {
            (
                center.0 + (middle.0 - center.0) * share,
                center.1 + (middle.1 - center.1) * share,
            )
        };
        const LEAST: f64 = 0.1;
        let center = match is_whole(center, LEAST) {
            true => center,
            false => toward(1.0 - most(|out| is_whole(toward(1.0 - out), LEAST))),
        };
        let share = most(|share| is_whole(center, share));
        // Whole pixels, and none that is outside in part.
        let inward = |center: f64, half: f64, whole: u32| {
            // What is below zero becomes zero.
            let from = (center - half * share).ceil() as u32;
            let to = (center + half * share).floor() as u32;
            let from = from.min(whole.saturating_sub(1));
            (from, to.min(whole).saturating_sub(from).max(1))
        };
        let (x, width) = inward(center.0, half.0, frame.0);
        let (y, height) = inward(center.1, half.1, frame.1);
        Area {
            x,
            y,
            width,
            height,
        }
    }
}

/// The largest share of one for which something is so, if it is so for each smaller one.
fn most(is_so: impl Fn(f64) -> bool) -> f64 {
    let (mut least, mut most) = (0.0, 1.0);
    if is_so(most) {
        return most;
    }
    for _ in 0..40 {
        let middle = f64::midpoint(least, most);
        match is_so(middle) {
            true => least = middle,
            false => most = middle,
        }
    }
    least
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (400, 300);

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_crop_goes_with_what_it_shows() {
        let mut now = Geometry::default();
        now.set_crop(Some(area(10, 20, 100, 50)), SIZE);
        now.turn(Turn::quarters(1), SIZE);
        assert_eq!(now.area(SIZE), area(300 - 20 - 50, 10, 50, 100));
        now.flip(SIZE);
        assert_eq!(now.area(SIZE), area(20, 10, 50, 100));
        // Four turns are none, also of a flipped picture.
        let before = now;
        for _ in 0..4 {
            now.turn(Turn::quarters(1), SIZE);
        }
        assert_eq!(now, before);
        now.flip(SIZE);
        now.turn(Turn::quarters(-1), SIZE);
        assert_eq!(now.area(SIZE), area(10, 20, 100, 50));
        assert_eq!((now.turn, now.is_flipped), (Turn::NONE, false));
        now.set_crop(Some(area(0, 0, 400, 300)), SIZE);
        assert_eq!(now, Geometry::default());
    }

    #[test]
    fn a_smaller_picture_stays_that_much_smaller() {
        let mut now = Geometry {
            size: Some((200, 150)),
            ..Geometry::default()
        };
        now.set_crop(Some(area(0, 0, 100, 100)), SIZE);
        assert_eq!(now.size(SIZE), (50, 50));
        now.set_crop(None, SIZE);
        assert_eq!(now.size(SIZE), (200, 150));
        now.turn(Turn::quarters(1), SIZE);
        assert_eq!(now.size(SIZE), (150, 200));
    }

    #[test]
    fn a_straightened_picture_has_no_empty_corners() {
        for degrees in [-45.0, -10.0, -0.3, 0.3, 7.0, 45.0] {
            for crop in [
                None,
                Some(area(0, 0, 50, 40)),
                Some(area(390, 290, 10, 10)),
                Some(area(100, 100, 200, 100)),
                Some(area(0, 0, 400, 20)),
            ] {
                let mut now = Geometry::default();
                now.set_crop(crop, SIZE);
                now.set_straighten(degrees, SIZE);
                let left = now.area(SIZE);
                let (x, y) = (f64::from(left.x), f64::from(left.y));
                let (width, height) = (f64::from(left.width), f64::from(left.height));
                let case = format!("{degrees} {crop:?}: {left:?}");
                // A side that is one pixel long cannot be shorter.
                if left.width > 1 && left.height > 1 {
                    for at in [
                        (x, y),
                        (x + width, y),
                        (x, y + height),
                        (x + width, y + height),
                    ] {
                        assert!(now.has(at, SIZE), "{case}");
                    }
                }
                if crop.is_none() {
                    assert!(left.width >= 170 && left.height >= 125, "{case}");
                }
            }
        }
        // In the middle there is room for all of it.
        let mut now = Geometry::default();
        now.set_crop(Some(area(100, 100, 200, 100)), SIZE);
        now.set_straighten(3.0, SIZE);
        assert_eq!(now.area(SIZE), area(100, 100, 200, 100));
    }

    #[test]
    fn wild_numbers_do_no_harm() {
        let wild = Geometry {
            straighten: f32::NAN,
            crop: Some(area(u32::MAX, 5, u32::MAX, 0)),
            size: Some((0, u32::MAX)),
            ..Geometry::default()
        };
        assert_eq!(wild.area(SIZE), area(399, 5, 1, 1));
        assert_eq!(wild.size(SIZE), (1, MOST_SIDE));
        let mut turned = wild;
        turned.flip(SIZE);
        assert_eq!(turned.area((1, 1)), area(0, 0, 1, 1));
        let text = r#"{ "turn": 7, "crop": { "x": 1, "y": 2, "width": 3, "height": 4 } }"#;
        let read: Geometry = deck_core::serde_json::from_str(text).unwrap();
        assert_eq!(
            (read.turn, read.area(SIZE)),
            (Turn::quarters(3), area(1, 2, 3, 4))
        );
    }

    #[test]
    fn a_size_of_its_own_has_limits() {
        let mut geometry = Geometry::default();
        geometry.set_size((50, 40), (100, 80));
        assert_eq!(geometry.size((100, 80)), (50, 40));
        geometry.set_size((0, 1_000_000), (100, 80));
        assert_eq!(geometry.size((100, 80)), (1, MOST_SIDE));
        geometry.set_size((100, 80), (100, 80));
        assert_eq!(geometry, Geometry::default());
    }
}
