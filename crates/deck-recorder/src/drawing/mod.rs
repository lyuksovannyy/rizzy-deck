//! What a user draws on a picture or a film: arrows, lines, shapes and text.
//!
//! Places and sizes are in pixels of the upright original. An [`Affine`] says where these are in what is made of it,
//! however that is cropped, turned and resized. So a mark stays on what it is about, and is sharp in every size.
//!
//! `deck-media` draws them on pictures, and [`takes`](crate::takes) on films and GIFs, with the same [`Mark::draw`].

mod marks;

pub use marks::{Fill, Frame, LEAST_LETTERS, Mark, Shape, Words};

/// A place in a picture, in its pixels.
pub type Place = (f32, f32);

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
    pub fn of(place: impl Fn(Pair) -> Pair) -> Self {
        let start = place((0.0, 0.0));
        let way = |to: Pair| (to.0 - start.0, to.1 - start.1);
        Self {
            across: way(place((1.0, 0.0))),
            down: way(place((0.0, 1.0))),
            start,
        }
    }
}
