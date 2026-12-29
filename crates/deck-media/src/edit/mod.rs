//! What can be changed about a picture.
//!
//! The file is never touched by this: a [`PictureEdit`] is a list of wishes, and [`render`] makes new pixels of the
//! original and the list. The same function makes the preview and the file. The order is always this one: the original,
//! upright; brightness, contrast and saturation; the turn and the flip; straightening; the crop; the size.

mod geometry;
mod look;
mod render;

pub use geometry::{Geometry, MOST_SIDE, MOST_STRAIGHTEN};
pub use look::Look;
pub use render::{Part, halved, render};

use serde::{Deserialize, Serialize};

/// The most pixels of a picture that is edited. There have to be several copies of it at once.
pub const MOST_EDITED: u64 = 100_000_000;

/// Everything that is changed about a picture.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureEdit {
    /// Its light and colors.
    pub look: Look,
    /// Which part of it is seen, and how.
    pub geometry: Geometry,
}

impl PictureEdit {
    /// Whether nothing is changed.
    pub fn is_empty(&self) -> bool {
        self.look.is_none() && self.geometry == Geometry::default()
    }
}
