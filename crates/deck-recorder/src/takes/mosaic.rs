//! Where the videos of a recording are seen on the stage. Pure: the same input, the same output.
//!
//! To be written (package 1): [`Layout::Spiral`] and [`Layout::Rows`], which are laid out as
//! [`Layout::Grid`] so far. The signatures are final.

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

/// The space between two videos, in the units of the stage.
pub const GAP: f32 = 6.0;

/// How the videos are laid out, as the user picks it and as it is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    /// The biggest at the top, the others curling inward below it.
    #[default]
    Spiral,
    /// The biggest at the top, the others in rows below it.
    Rows,
    /// Equal cells.
    Grid,
    /// One row.
    SideBySide,
    /// Where the user put them.
    Custom,
}

impl LayoutMode {
    /// All of them, in the order of the menu.
    pub const ALL: [Self; 5] = [
        Self::Spiral,
        Self::Rows,
        Self::Grid,
        Self::SideBySide,
        Self::Custom,
    ];

    /// What it is called in front of the user.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Spiral => "Spiral",
            Self::Rows => "Rows",
            Self::Grid => "Grid",
            Self::SideBySide => "Side by side",
            Self::Custom => "Custom",
        }
    }
}

/// The space the videos share. Its units are those of the page, before the zoom of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct StageSize {
    /// Across.
    pub width: f32,
    /// Down.
    pub height: f32,
}

impl StageSize {
    /// A size.
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    fn is_usable(self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// A rectangle on the stage, from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct StageRect {
    /// From the left edge.
    pub x: f32,
    /// From the top edge.
    pub y: f32,
    /// Across.
    pub width: f32,
    /// Down.
    pub height: f32,
}

impl StageRect {
    /// A rectangle.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The largest rectangle of the shape of `size` in the middle of this one.
    #[must_use]
    pub fn fitted(self, size: (u32, u32)) -> Self {
        let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let scale = (self.width / width).min(self.height / height);
        let (width, height) = (width * scale, height * scale);
        Self {
            x: self.x + (self.width - width) / 2.0,
            y: self.y + (self.height - height) / 2.0,
            width,
            height,
        }
    }

    fn is_usable(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && StageSize::new(self.width, self.height).is_usable()
    }
}

/// Where one video is.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    /// Which one: its place in what was given to [`layout`].
    pub input: usize,
    /// Where. Except in [`Layout::Custom`] it has the shape of the video; there the picture is fitted
    /// into it.
    pub rect: StageRect,
}

/// Rectangles, and the stage they were made for. On a stage of another size they keep their shapes
/// and distances: the whole is scaled and centered.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Arrangement {
    /// The stage.
    pub stage: StageSize,
    /// The videos from the bottom to the top, as they may overlap.
    pub places: Vec<Placed>,
}

impl Arrangement {
    /// The rectangles on a stage of another size. Those that make no sense are left out.
    pub fn on(&self, stage: StageSize) -> Vec<Placed> {
        if !self.stage.is_usable() || !stage.is_usable() {
            return Vec::new();
        }
        let scale = (stage.width / self.stage.width).min(stage.height / self.stage.height);
        let left = (stage.width - self.stage.width * scale) / 2.0;
        let top = (stage.height - self.stage.height * scale) / 2.0;
        let places = self.places.iter().filter(|place| place.rect.is_usable());
        let places = places.map(|Placed { input, rect }| Placed {
            input: *input,
            rect: StageRect {
                x: left + rect.x * scale,
                y: top + rect.y * scale,
                width: rect.width * scale,
                height: rect.height * scale,
            },
        });
        places.collect()
    }
}

/// How to lay out, with what that needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layout<'a> {
    /// [`LayoutMode::Spiral`].
    Spiral,
    /// [`LayoutMode::Rows`].
    Rows,
    /// [`LayoutMode::Grid`].
    Grid,
    /// [`LayoutMode::SideBySide`].
    SideBySide,
    /// [`LayoutMode::Custom`]. A video that it does not place goes to the place it has in
    /// [`Self::Spiral`], below the others.
    Custom(&'a Arrangement),
}

/// The order of the videos: the one with the most pixels first, and equal ones as they came. The
/// digit keys go by it, and so does a custom arrangement for new recordings.
pub fn ranks(sizes: &[(u32, u32)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|input| {
        let (width, height) = sizes[*input];
        Reverse(u64::from(width) * u64::from(height))
    });
    order
}

/// Places videos of these sizes, in pixels after cropping, on the stage. Every video is placed once,
/// in the order they are drawn in, which is that of [`ranks`] but for [`Layout::Custom`]. Empty for a
/// stage without room.
pub fn layout(layout: &Layout<'_>, sizes: &[(u32, u32)], stage: StageSize) -> Vec<Placed> {
    if !stage.is_usable() || sizes.is_empty() {
        return Vec::new();
    }
    let columns = match layout {
        Layout::SideBySide => sizes.len(),
        Layout::Spiral | Layout::Rows | Layout::Grid => (sizes.len() as f64).sqrt().ceil() as usize,
        Layout::Custom(arrangement) => return custom(arrangement, sizes, stage),
    };
    grid(sizes, stage, columns)
}

fn custom(arrangement: &Arrangement, sizes: &[(u32, u32)], stage: StageSize) -> Vec<Placed> {
    let mut is_placed = vec![false; sizes.len()];
    let mut placed = arrangement.on(stage);
    placed.retain(|place| {
        (is_placed.get_mut(place.input)).is_some_and(|done| !std::mem::replace(done, true))
    });
    let mut others = layout(&Layout::Spiral, sizes, stage);
    others.retain(|place| !is_placed[place.input]);
    others.extend(placed);
    others
}

/// Equal cells; those of a last row that is not full are in its middle.
fn grid(sizes: &[(u32, u32)], stage: StageSize, columns: usize) -> Vec<Placed> {
    let rows = sizes.len().div_ceil(columns);
    // On a tiny stage the gaps must not take all of it.
    let gap = GAP.min(stage.width / (4 * columns) as f32);
    let gap = gap.min(stage.height / (4 * rows) as f32);
    let width = (stage.width - gap * (columns - 1) as f32) / columns as f32;
    let height = (stage.height - gap * (rows - 1) as f32) / rows as f32;
    let places = ranks(sizes).into_iter().enumerate().map(|(n, input)| {
        let (row, column) = (n / columns, n % columns);
        let in_row = columns.min(sizes.len() - row * columns);
        let indent = (columns - in_row) as f32 * (width + gap) / 2.0;
        let cell = StageRect {
            x: indent + column as f32 * (width + gap),
            y: row as f32 * (height + gap),
            width,
            height,
        };
        Placed {
            input,
            rect: cell.fitted(sizes[input]),
        }
    });
    places.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: StageSize = StageSize::new(1200.0, 700.0);
    const REAL: [(u32, u32); 3] = [(1920, 1080), (3440, 1440), (1920, 1080)];

    #[test]
    fn the_biggest_comes_first_and_equal_ones_as_they_came() {
        assert_eq!(ranks(&REAL), [1, 0, 2]);
        assert_eq!(ranks(&[]), [0; 0]);
    }

    #[test]
    fn every_video_is_placed_once_on_the_stage() {
        let saved = Arrangement::default();
        let modes = [
            Layout::Spiral,
            Layout::Rows,
            Layout::Grid,
            Layout::SideBySide,
            Layout::Custom(&saved),
        ];
        for mode in modes {
            for count in 1..12 {
                let sizes: Vec<_> = REAL.iter().copied().cycle().take(count).collect();
                let placed = layout(&mode, &sizes, STAGE);
                let mut inputs: Vec<_> = placed.iter().map(|place| place.input).collect();
                inputs.sort_unstable();
                assert_eq!(inputs, (0..count).collect::<Vec<_>>(), "{mode:?}");
                for Placed { rect, .. } in placed {
                    assert!(rect.x >= -0.01 && rect.x + rect.width <= STAGE.width + 0.01);
                    assert!(rect.y >= -0.01 && rect.y + rect.height <= STAGE.height + 0.01);
                }
            }
            assert!(layout(&mode, &REAL, StageSize::new(0.0, 5.0)).is_empty());
            assert!(layout(&mode, &[], STAGE).is_empty());
        }
    }

    #[test]
    fn a_custom_layout_is_scaled_as_a_whole_and_completed() {
        let place = |input, x, y, width, height| Placed {
            input,
            rect: StageRect::new(x, y, width, height),
        };
        let saved = Arrangement {
            stage: StageSize::new(600.0, 350.0),
            places: vec![
                place(2, 0.0, 0.0, 600.0, 300.0),
                place(0, 500.0, 250.0, 100.0, 50.0),
                // Of a video that is not there, twice the same, and nonsense.
                place(7, 0.0, 0.0, 1.0, 1.0),
                place(0, 0.0, 0.0, 1.0, 1.0),
                place(1, 0.0, 0.0, f32::NAN, 1.0),
            ],
        };
        // Twice the size, and wider by 100, which are shared by both sides.
        let placed = layout(
            &Layout::Custom(&saved),
            &REAL,
            StageSize::new(1300.0, 700.0),
        );
        assert_eq!(placed[0].input, 1);
        assert_eq!(
            placed[1..],
            [
                place(2, 50.0, 0.0, 1200.0, 600.0),
                place(0, 1050.0, 500.0, 200.0, 100.0)
            ]
        );
    }
}
