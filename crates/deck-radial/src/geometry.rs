//! Where the slots of a ring are, and which one the pointer means.
//!
//! Slot 0 is at the top and the others follow clockwise. Each slot owns the whole sector around its
//! direction, from the edge of the dead zone to infinity, so a quick flick selects no matter how
//! far it goes. The y axis points down, as on every screen.

use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;
use std::ops::{Add, Mul, Sub};

/// A position, or the distance between two, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// To the right.
    pub x: f64,
    /// Down.
    pub y: f64,
}

impl Point {
    /// The origin.
    pub const ZERO: Self = Self::new(0.0, 0.0);

    /// A point.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// The distance from the origin.
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    /// The same direction, but not further from the origin than `max`.
    #[must_use]
    pub fn clamp_length(self, max: f64) -> Self {
        let length = self.length();
        if length > max && length > 0.0 {
            self * (max / length)
        } else {
            self
        }
    }

    /// Whether both coordinates are numbers.
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// The point in the direction `angle`, in radians clockwise from the top.
    pub fn at_angle(angle: f64, distance: f64) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self::new(sin * distance, -cos * distance)
    }
}

impl Add for Point {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for Point {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }
}

impl Mul<f64> for Point {
    type Output = Self;

    fn mul(self, by: f64) -> Self {
        Self::new(self.x * by, self.y * by)
    }
}

/// A rectangle, such as a display.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// How wide it is.
    pub width: f64,
    /// How high it is.
    pub height: f64,
}

impl Rect {
    /// A rectangle.
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The middle.
    pub fn center(self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Whether the point is inside. The right and bottom edges are not.
    pub fn contains(self, point: Point) -> bool {
        (self.x..self.x + self.width).contains(&point.x)
            && (self.y..self.y + self.height).contains(&point.y)
    }
}

/// The shape of an open ring.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    /// How many slots it has, empty ones included.
    pub slots: usize,
    /// The radius around the centre in which nothing is selected.
    pub dead_zone: f64,
    /// The radius on which the items are drawn. Selecting works beyond it too.
    pub radius: f64,
}

/// Where to draw one slot, relative to the centre of the ring. Angles are in radians, clockwise
/// from the top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotLayout {
    /// The number of the slot.
    pub slot: usize,
    /// The direction of its middle.
    pub angle: f64,
    /// Where its sector starts. Below zero for slot 0.
    pub start: f64,
    /// Where its sector ends.
    pub end: f64,
    /// The middle of the item.
    pub center: Point,
}

impl Ring {
    /// The angle one slot takes.
    pub fn step(self) -> f64 {
        TAU / self.slots.max(1) as f64
    }

    /// The slot the pointer means when it is `offset` away from the centre. `None` in the dead
    /// zone, whose edge already belongs to the slots.
    pub fn slot_at(self, offset: Point) -> Option<usize> {
        if self.slots == 0 || !offset.is_finite() {
            return None;
        }
        let length = offset.length();
        if length < self.dead_zone || length == 0.0 {
            return None;
        }
        let angle = offset.x.atan2(-offset.y).rem_euclid(TAU);
        // Rounding can lead one past the last slot, which is the first again.
        Some(((angle / self.step() + 0.5).floor() as usize) % self.slots)
    }

    /// Where to draw every slot.
    pub fn layout(self) -> Vec<SlotLayout> {
        let step = self.step();
        (0..self.slots)
            .map(|slot| {
                let angle = slot as f64 * step;
                SlotLayout {
                    slot,
                    angle,
                    start: angle - step / 2.0,
                    end: angle + step / 2.0,
                    center: Point::at_angle(angle, self.radius),
                }
            })
            .collect()
    }

    /// The largest an item can be, as the diameter of a circle, so that neighbours keep `gap`
    /// between them.
    pub fn max_item_size(self, gap: f64) -> f64 {
        let room = if self.slots < 2 {
            self.radius * 2.0
        } else {
            2.0 * self.radius * (self.step() / 2.0).sin()
        };
        (room - gap).max(0.0)
    }
}

/// Moves the centre of a ring so that a circle of `reach` around it stays on the screen. A screen
/// that is too small gets it in the middle.
pub fn keep_on_screen(center: Point, reach: f64, screen: Rect) -> Point {
    let fit = |value: f64, start: f64, size: f64| {
        if size < reach * 2.0 {
            start + size / 2.0
        } else {
            value.clamp(start + reach, start + size - reach)
        }
    };
    Point::new(
        fit(center.x, screen.x, screen.width),
        fit(center.y, screen.y, screen.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(slots: usize) -> Ring {
        Ring {
            slots,
            dead_zone: 30.0,
            radius: 120.0,
        }
    }

    #[test]
    fn slots_go_clockwise_from_the_top() {
        let four = ring(4);
        assert_eq!(four.slot_at(Point::new(0.0, -50.0)), Some(0));
        assert_eq!(four.slot_at(Point::new(50.0, 0.0)), Some(1));
        assert_eq!(four.slot_at(Point::new(0.0, 50.0)), Some(2));
        assert_eq!(four.slot_at(Point::new(-50.0, 0.0)), Some(3));
    }

    #[test]
    fn every_degree_belongs_to_the_nearest_slot() {
        for slots in 1..=9 {
            let ring = ring(slots);
            let step = 360.0 / slots as f64;
            for tenth in 0..3600 {
                let degrees = f64::from(tenth) / 10.0 + 0.05;
                let nearest = (0..slots)
                    .min_by(|a, b| {
                        let far = |slot: usize| {
                            let apart = (degrees - slot as f64 * step).abs() % 360.0;
                            apart.min(360.0 - apart)
                        };
                        far(*a).total_cmp(&far(*b))
                    })
                    .unwrap();
                for distance in [30.5, 120.0, 1e6] {
                    let at = Point::at_angle(degrees.to_radians(), distance);
                    let found = ring.slot_at(at).unwrap();
                    // On the exact border either neighbour is right.
                    let apart = (degrees - nearest as f64 * step).abs() % 360.0;
                    let apart = apart.min(360.0 - apart);
                    if (apart - step / 2.0).abs() > 1e-6 {
                        assert_eq!(found, nearest, "{slots} slots, {degrees} degrees");
                    }
                }
            }
        }
    }

    #[test]
    fn the_dead_zone_selects_nothing_and_its_edge_does() {
        let ring = ring(8);
        assert_eq!(ring.slot_at(Point::ZERO), None);
        assert_eq!(ring.slot_at(Point::new(0.0, -29.9)), None);
        assert_eq!(ring.slot_at(Point::new(0.0, -30.0)), Some(0));
        let without = Ring {
            dead_zone: 0.0,
            ..ring
        };
        assert_eq!(without.slot_at(Point::ZERO), None);
        assert_eq!(without.slot_at(Point::new(0.1, 0.0)), Some(2));
    }

    #[test]
    fn nonsense_selects_nothing() {
        assert_eq!(ring(0).slot_at(Point::new(50.0, 0.0)), None);
        assert_eq!(ring(4).slot_at(Point::new(f64::NAN, 50.0)), None);
        assert_eq!(ring(4).slot_at(Point::new(f64::INFINITY, 50.0)), None);
    }

    #[test]
    fn items_are_drawn_where_they_are_selected() {
        for slots in 1..=9 {
            let layout = ring(slots).layout();
            assert_eq!(layout.len(), slots);
            for place in &layout {
                assert_eq!(ring(slots).slot_at(place.center), Some(place.slot));
                assert!((place.center.length() - 120.0).abs() < 1e-9);
            }
            for pair in layout.windows(2) {
                assert!((pair[0].end - pair[1].start).abs() < 1e-9);
            }
            assert!((layout[0].center.y + 120.0).abs() < 1e-9);
        }
        assert!(ring(0).layout().is_empty());
    }

    #[test]
    fn neighbours_do_not_touch() {
        for slots in 2..=9 {
            let ring = ring(slots);
            let layout = ring.layout();
            let apart = (layout[0].center - layout[1].center).length();
            assert!((ring.max_item_size(8.0) - (apart - 8.0)).abs() < 1e-9);
        }
        assert_eq!(ring(9).max_item_size(1e4), 0.0);
    }

    #[test]
    fn the_ring_stays_on_the_screen() {
        let screen = Rect::new(1920.0, 0.0, 1000.0, 800.0);
        let fit = |x, y| keep_on_screen(Point::new(x, y), 200.0, screen);
        assert_eq!(fit(1920.0, 0.0), Point::new(2120.0, 200.0));
        assert_eq!(fit(2919.0, 799.0), Point::new(2720.0, 600.0));
        assert_eq!(fit(2400.0, 400.0), Point::new(2400.0, 400.0));
        let tiny = Rect::new(0.0, 0.0, 100.0, 1000.0);
        let at = keep_on_screen(Point::new(5.0, 500.0), 200.0, tiny);
        assert_eq!(at, Point::new(50.0, 500.0));
    }

    #[test]
    fn lengths_are_clamped() {
        assert_eq!(
            Point::new(300.0, 400.0).clamp_length(50.0),
            Point::new(30.0, 40.0)
        );
        assert_eq!(
            Point::new(3.0, 4.0).clamp_length(50.0),
            Point::new(3.0, 4.0)
        );
        assert_eq!(Point::ZERO.clamp_length(0.0), Point::ZERO);
    }
}
