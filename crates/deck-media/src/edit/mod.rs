//! What can be changed about a picture.
//!
//! The file is never touched by this: a [`PictureEdit`] is a list of wishes, and [`render`] makes new pixels of the
//! original and the list. The same function makes the preview and the file. The order is always this one: the original,
//! upright; brightness, contrast and saturation; the covers; the turn and the flip; straightening; the crop; the size;
//! the marks.
//!
//! Covers and marks are placed in pixels of the upright original, so they stay on what they are about when the crop
//! changes.

mod cover;
mod geometry;
mod look;
mod marks;
mod render;

pub use cover::Cover;
pub use geometry::{Affine, Geometry, MOST_SIDE, MOST_STRAIGHTEN};
pub use look::Look;
pub use marks::{Frame, LEAST_LETTERS, Mark, Shape, Words};
pub use render::{Part, halved, render};

use serde::{Deserialize, Serialize};

/// The most pixels of a picture that is edited. There have to be several copies of it at once.
pub const MOST_EDITED: u64 = 100_000_000;

/// A place in a picture, in its pixels.
pub type Place = (f32, f32);

/// Everything that is changed about a picture.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureEdit {
    /// Its light and colors.
    pub look: Look,
    /// What nobody is to see. The pixels below are gone before anything else is made of the picture.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<Cover>,
    /// Which part of it is seen, and how.
    pub geometry: Geometry,
    /// What is drawn on it, from the bottom to the top.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
}

impl PictureEdit {
    /// Whether nothing is changed.
    pub fn is_empty(&self) -> bool {
        self.look.is_none()
            && self.geometry == Geometry::default()
            && self.covers.is_empty()
            && self.marks.is_empty()
    }
}
