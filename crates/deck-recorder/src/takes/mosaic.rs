//! Where the videos of a recording are seen on the stage. Pure: the same input, the same output.
//!
//! Except in [`Layout::Custom`] no two videos overlap, each keeps its shape, and the whole is as large as
//! fits, in the middle of the stage. Their order is that of [`ranks`]:
//!
//! ```text
//! Spiral, 5 videos      if the first is     Spiral, 7 videos      Rows, 5 videos    Side by side
//! [       1       ]     higher than wide    [       1       ]     [      1      ]   [ 1 ][ 2 ][ 3 ]
//! [   2   ][5][ 4 ]     [   ][    2    ]    [   ][3 ][4 ][5 ]     [  2  ][  3  ]
//! [       ][  3   ]     [ 1 ][  5 ][   ]    [ 2 ][ 6 ][ 7 ]       [  4  ][  5  ]
//!                       [   ][  4 ][ 3 ]
//! ```

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::ops::Range;

/// The space between two videos, in the units of the stage.
pub const GAP: f32 = 6.0;

/// How the videos are laid out, as the user picks it and as it is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    /// The biggest at the top, the others curling inward below it: left, bottom, right and so on. It is
    /// at the left if it is higher than wide.
    #[default]
    Spiral,
    /// The biggest at the top, the others in rows below it.
    Rows,
    /// Equal cells.
    Grid,
    /// One row, all equally high.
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

    /// This rectangle moved, and made smaller where it is larger, so that it is on the stage.
    #[must_use]
    pub fn kept_on(self, stage: StageSize) -> Self {
        let (width, height) = (self.width.min(stage.width), self.height.min(stage.height));
        Self {
            x: self.x.min(stage.width - width).max(0.0),
            y: self.y.min(stage.height - height).max(0.0),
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
    /// The rectangles on a stage of another size. Those that make no sense are left out, and those that
    /// are not all on their stage, as in a file that was changed by hand, are put there.
    pub fn on(&self, stage: StageSize) -> Vec<Placed> {
        if !self.stage.is_usable() || !stage.is_usable() {
            return Vec::new();
        }
        let scale = (stage.width / self.stage.width).min(stage.height / self.stage.height);
        let left = (stage.width - self.stage.width * scale) / 2.0;
        let top = (stage.height - self.stage.height * scale) / 2.0;
        let places = self.places.iter().filter(|place| place.rect.is_usable());
        let places = places.map(|Placed { input, rect }| {
            let rect = rect.kept_on(self.stage);
            Placed {
                input: *input,
                rect: StageRect {
                    x: left + rect.x * scale,
                    y: top + rect.y * scale,
                    width: rect.width * scale,
                    height: rect.height * scale,
                },
            }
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
    /// [`LayoutMode::Custom`]. A video that it does not place goes where there is room, or else to the
    /// place it has in [`Self::Spiral`], above the others.
    Custom(&'a Arrangement),
}

/// The order of the videos: the one with the most pixels first, and equal ones as they came. The
/// digit keys go by it, and so does a custom arrangement for recordings without
/// one of their own.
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
    match layout {
        Layout::Spiral => spiral(sizes, stage),
        Layout::Rows => {
            let columns = square(sizes.len() - 1);
            let rows = std::iter::once(0..1);
            let rows = rows.chain((1..sizes.len()).step_by(columns).map(|start| {
                let end = (start + columns).min(sizes.len());
                start..end
            }));
            stack(sizes, stage, &rows.collect::<Vec<_>>())
        }
        Layout::Grid => grid(sizes, stage),
        Layout::SideBySide => stack(sizes, stage, std::slice::from_ref(&(0..sizes.len()))),
        Layout::Custom(arrangement) => custom(arrangement, sizes, stage),
    }
}

/// How many columns a grid of so many has; one at least.
fn square(count: usize) -> usize {
    ((count as f64).sqrt().ceil() as usize).max(1)
}

/// How often the height goes into the width.
fn shape(size: (u32, u32)) -> f64 {
    f64::from(size.0.max(1)) / f64::from(size.1.max(1))
}

/// The gap for so many columns and rows. On a tiny stage the gaps must not take all of it.
fn gap_for(stage: StageSize, columns: usize, rows: usize) -> f32 {
    GAP.min(stage.width / (4 * columns) as f32)
        .min(stage.height / (4 * rows) as f32)
}

fn custom(arrangement: &Arrangement, sizes: &[(u32, u32)], stage: StageSize) -> Vec<Placed> {
    let mut is_placed = vec![false; sizes.len()];
    let mut placed = arrangement.on(stage);
    placed.retain(|place| {
        (is_placed.get_mut(place.input)).is_some_and(|done| !std::mem::replace(done, true))
    });
    let spiral = spiral(sizes, stage);
    if placed.is_empty() {
        return spiral;
    }
    // Above the others, as they are opaque: a video that was just turned on must not stay hidden.
    for mut place in spiral {
        if is_placed[place.input] {
            continue;
        }
        let room = free_room(&placed, stage, sizes[place.input]);
        let area = |rect: StageRect| rect.width * rect.height;
        if let Some(room) = room.filter(|room| area(*room) * 4.0 >= area(place.rect)) {
            place.rect = room;
        }
        placed.push(place);
    }
    placed
}

/// The largest rectangle of the shape of `size` that touches none of these.
fn free_room(taken: &[Placed], stage: StageSize, size: (u32, u32)) -> Option<StageRect> {
    let across = taken.iter().map(|place| (place.rect.x, place.rect.width));
    let mut lefts: Vec<f32> = across.clone().map(|(x, width)| x + width + GAP).collect();
    lefts.push(0.0);
    let mut rights: Vec<f32> = across.map(|(x, _)| x - GAP).collect();
    rights.push(stage.width);
    let mut best: Option<StageRect> = None;
    for left in &lefts {
        for right in rights.iter().filter(|right| *right > left) {
            // What is taken between these two, from the top to the bottom.
            let between = taken.iter().map(|place| place.rect);
            let between = between.filter(|rect| {
                rect.x < right + GAP - 0.01 && rect.x + rect.width > left - GAP + 0.01
            });
            let mut taken: Vec<(f32, f32)> = between
                .map(|rect| (rect.y - GAP, rect.y + rect.height + GAP))
                .collect();
            taken.push((stage.height, stage.height));
            taken.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut top = 0.0_f32;
            for (start, end) in taken {
                if start > top {
                    let room = StageRect::new(*left, top, right - left, start - top).fitted(size);
                    if best.is_none_or(|best| room.width > best.width) {
                        best = Some(room);
                    }
                }
                top = top.max(end);
            }
        }
    }
    best
}

/// Equal cells; those of a last row that is not full are in its middle.
fn grid(sizes: &[(u32, u32)], stage: StageSize) -> Vec<Placed> {
    let columns = square(sizes.len());
    let rows = sizes.len().div_ceil(columns);
    let gap = gap_for(stage, columns, rows);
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

/// Rows below each other, given as ranges of ranks. The videos of a row are equally high. With more than one
/// row, the first has twice the height of the others where there is room, and nothing gets larger than the
/// first video.
fn stack(sizes: &[(u32, u32)], stage: StageSize, rows: &[Range<usize>]) -> Vec<Placed> {
    let order = ranks(sizes);
    let shapes: Vec<f64> = order.iter().map(|input| shape(sizes[*input])).collect();
    let most = rows.iter().map(Range::len).max().unwrap_or(1);
    let gap = f64::from(gap_for(stage, most, rows.len()));
    let (across, down) = (f64::from(stage.width), f64::from(stage.height));
    let width_of = |row: &Range<usize>, height: f64| {
        shapes[row.clone()].iter().sum::<f64>() * height + gap * (row.len() - 1) as f64
    };

    // The height at which a row is as wide as the stage.
    let full = |row: &Range<usize>| {
        let gaps = width_of(row, 0.0);
        (across - gaps) / (width_of(row, 1.0) - gaps)
    };
    let first = full(&rows[0]);
    let widest = shapes.iter().copied().fold(0.0, f64::max);
    let share = |n: usize| match n {
        0 if rows.len() > 1 => (widest / shapes[0]).sqrt().max(2.0),
        _ => 1.0,
    };
    let limits = rows.iter().enumerate().map(|(n, row)| match n {
        0 => first,
        _ => {
            let widest = shapes[row.clone()].iter().copied().fold(0.0, f64::max);
            full(row).min(first * (shapes[0] / widest).sqrt())
        }
    });
    let limits: Vec<f64> = limits.collect();
    let heights = shared(down - gap * (rows.len() - 1) as f64, &limits, share);

    let used = heights.iter().sum::<f64>() + gap * (rows.len() - 1) as f64;
    let mut y = (down - used) / 2.0;
    let mut placed = Vec::with_capacity(sizes.len());
    for (row, height) in rows.iter().zip(heights) {
        let mut x = (across - width_of(row, height)) / 2.0;
        for rank in row.clone() {
            let width = shapes[rank] * height;
            placed.push(Placed {
                input: order[rank],
                rect: Area(x, y, width, height).rect(),
            });
            x += width + gap;
        }
        y += height + gap;
    }
    placed
}

/// Shares `room` out by `share`, but gives none more than its limit.
fn shared(room: f64, limits: &[f64], share: impl Fn(usize) -> f64) -> Vec<f64> {
    let mut given: Vec<Option<f64>> = vec![None; limits.len()];
    loop {
        let open = || (0..limits.len()).filter(|n| given[*n].is_none());
        let left = room - given.iter().flatten().sum::<f64>();
        let each = left / open().map(&share).sum::<f64>();
        let full: Vec<usize> = open().filter(|n| share(*n) * each >= limits[*n]).collect();
        if full.is_empty() {
            let all = given.iter().enumerate();
            return all
                .map(|(n, given)| given.unwrap_or_else(|| share(n) * each))
                .collect();
        }
        for n in full {
            given[n] = Some(limits[n]);
        }
    }
}

/// Left, top, width and height, while it is still computed with.
#[derive(Debug, Clone, Copy)]
struct Area(f64, f64, f64, f64);

impl Area {
    fn rect(self) -> StageRect {
        StageRect::new(self.0 as f32, self.1 as f32, self.2 as f32, self.3 as f32)
    }
}

fn spiral(sizes: &[(u32, u32)], stage: StageSize) -> Vec<Placed> {
    let order = ranks(sizes);
    let sizes: Vec<(u32, u32)> = order.iter().map(|input| sizes[*input]).collect();
    let spiral = Spiral::new(&sizes);
    let place = |gap: f64| {
        let areas = spiral.on(stage, gap);
        let sides = areas.iter().flat_map(|area| [area.2, area.3]);
        let least = sides.fold(f64::INFINITY, f64::min);
        (areas, least)
    };
    // Where the smallest video would be little more than the gaps around it, these get smaller.
    let gap = f64::from(GAP);
    let gaps = [gap, gap / 2.0, gap / 4.0, gap / 8.0];
    let placed = gaps.into_iter().find_map(|gap| {
        let (areas, least) = place(gap);
        (least >= 2.0 * gap).then_some(areas)
    });
    let areas = placed.unwrap_or_else(|| place(0.0).0);
    let places = order.into_iter().zip(areas);
    let places = places.map(|(input, area)| Placed {
        input,
        rect: area.rect(),
    });
    places.collect()
}

/// From so many videos on, those behind the second share a grid instead of curling on.
const MANY: usize = 6;
/// The shape of the cells of that grid.
const CELL: f64 = 16.0 / 9.0;

/// The videos by rank. Each takes a whole side of the space that those before it leave, and the ones behind it
/// share the rest.
struct Spiral {
    shapes: Vec<f64>,
    /// By video but the last: how much of the side they share with it the ones behind it take, so that none
    /// of them looks larger than it.
    parts: Vec<f64>,
}

/// The height of a group of videos is `by_width` times its width, plus `more` for the gaps.
#[derive(Clone, Copy)]
struct Height {
    by_width: f64,
    more: f64,
}

impl Spiral {
    /// For at least one size, ordered by rank.
    fn new(sizes: &[(u32, u32)]) -> Self {
        let shapes: Vec<f64> = sizes.iter().map(|size| shape(*size)).collect();
        let pixels =
            |rank: usize| f64::from(sizes[rank].0.max(1)) * f64::from(sizes[rank].1.max(1));
        let mut this = Self {
            parts: vec![1.0; sizes.len()],
            shapes,
        };
        for rank in (0..sizes.len() - 1).rev() {
            if this.is_grid(rank) {
                continue;
            }
            // The video and the rest with a shared side of length 1.
            let rest = this.height(rank + 1, 0.0).by_width;
            let (area, own) = if this.is_beside(rank) {
                (Area(0.0, 0.0, 1.0 / rest, 1.0), this.shapes[rank])
            } else {
                (Area(0.0, 0.0, 1.0, rest), 1.0 / this.shapes[rank])
            };
            let mut behind = Vec::new();
            this.place(rank + 1, area, 0.0, &mut behind);
            let parts = behind.iter().zip(rank + 1..).map(|(area, other)| {
                let wanted = (pixels(other) / pixels(rank)).clamp(0.25, 1.0);
                (wanted * own / (area.2 * area.3)).sqrt()
            });
            this.parts[rank] = parts.fold(1.0, f64::min);
        }
        this
    }

    /// Whether the videos from this one on are a grid.
    fn is_grid(&self, rank: usize) -> bool {
        self.shapes.len() >= MANY && rank >= 2
    }

    /// Whether it is at the left or right of the rest: every other one.
    fn is_beside(&self, rank: usize) -> bool {
        (rank % 2 == 0) == (self.shapes[0] < 1.0)
    }

    /// Whether it is at the right or bottom.
    fn is_after(&self, rank: usize) -> bool {
        rank % 4 >= 2
    }

    /// The columns and rows of the grid.
    fn cells(&self) -> (usize, usize) {
        let count = self.shapes.len() - 2;
        let columns = square(count);
        (columns, count.div_ceil(columns))
    }

    /// How high the videos from this one on are.
    fn height(&self, rank: usize, gap: f64) -> Height {
        if self.is_grid(rank) {
            let (columns, rows) = self.cells();
            let by_width = rows as f64 / (CELL * columns as f64);
            return Height {
                by_width,
                more: (rows - 1) as f64 * gap - by_width * (columns - 1) as f64 * gap,
            };
        }
        let (own, part) = (self.shapes[rank], self.parts[rank]);
        if rank + 1 == self.shapes.len() {
            return Height {
                by_width: 1.0 / own,
                more: 0.0,
            };
        }
        let rest = self.height(rank + 1, gap);
        if self.is_beside(rank) {
            let by_width = 1.0 / (own + part / rest.by_width);
            Height {
                by_width,
                more: (rest.more / rest.by_width - gap) * by_width,
            }
        } else {
            Height {
                by_width: 1.0 / own + part * rest.by_width,
                more: rest.more + gap,
            }
        }
    }

    /// Places all videos as large as fits.
    fn on(&self, stage: StageSize, gap: f64) -> Vec<Area> {
        let (across, down) = (f64::from(stage.width), f64::from(stage.height));
        let Height { by_width, more } = self.height(0, gap);
        let width = across.min((down - more) / by_width);
        let height = width * by_width + more;
        let area = Area((across - width) / 2.0, (down - height) / 2.0, width, height);
        let mut placed = Vec::with_capacity(self.shapes.len());
        self.place(0, area, gap, &mut placed);
        placed
    }

    /// Places the videos from this one on in an area of the shape that [`Self::height`] says.
    fn place(&self, rank: usize, area: Area, gap: f64, out: &mut Vec<Area>) {
        let Area(x, y, width, height) = area;
        if self.is_grid(rank) {
            self.place_grid(area, gap, out);
            return;
        }
        if rank + 1 == self.shapes.len() {
            out.push(area);
            return;
        }
        let (own, part) = (self.shapes[rank], self.parts[rank]);
        let rest = self.height(rank + 1, gap);
        // The rest is in the middle of the side it shares with this one.
        let (video, others) = if self.is_beside(rank) {
            let down = part * height;
            let across = (down - rest.more) / rest.by_width;
            let top = y + (height - down) / 2.0;
            let wide = own * height;
            if self.is_after(rank) {
                let video = Area(x + across + gap, y, wide, height);
                (video, Area(x, top, across, down))
            } else {
                let others = Area(x + wide + gap, top, across, down);
                (Area(x, y, wide, height), others)
            }
        } else {
            let across = part * width;
            let down = across * rest.by_width + rest.more;
            let left = x + (width - across) / 2.0;
            let high = width / own;
            if self.is_after(rank) {
                let video = Area(x, y + down + gap, width, high);
                (video, Area(left, y, across, down))
            } else {
                let others = Area(left, y + high + gap, across, down);
                (Area(x, y, width, high), others)
            }
        };
        out.push(video);
        self.place(rank + 1, others, gap, out);
    }

    fn place_grid(&self, Area(x, y, width, _): Area, gap: f64, out: &mut Vec<Area>) {
        let shapes = &self.shapes[2..];
        let (columns, _) = self.cells();
        let across = (width - (columns - 1) as f64 * gap) / columns as f64;
        let down = across / CELL;
        for (n, shape) in shapes.iter().enumerate() {
            let (row, column) = (n / columns, n % columns);
            let in_row = columns.min(shapes.len() - row * columns);
            let indent = (columns - in_row) as f64 * (across + gap) / 2.0;
            let wide = across.min(down * shape);
            let high = wide / shape;
            out.push(Area(
                x + indent + column as f64 * (across + gap) + (across - wide) / 2.0,
                y + row as f64 * (down + gap) + (down - high) / 2.0,
                wide,
                high,
            ));
        }
    }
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
        assert_eq!(placed[2].input, 1);
        assert_eq!(
            placed[..2],
            [
                place(2, 50.0, 0.0, 1200.0, 600.0),
                place(0, 1050.0, 500.0, 200.0, 100.0)
            ]
        );
    }

    #[test]
    fn a_video_without_a_place_is_seen() {
        const HD: (u32, u32) = (1920, 1080);
        let place = |input, x, y, width, height| Placed {
            input,
            rect: StageRect::new(x, y, width, height),
        };
        let with = |places: Vec<Placed>, sizes: &[(u32, u32)]| {
            let saved = Arrangement {
                stage: STAGE,
                places,
            };
            layout(&Layout::Custom(&saved), sizes, STAGE)
        };
        // The other one has nearly all of the stage: it goes above that.
        let placed = with(vec![place(0, 0.0, 12.0, 1200.0, 675.0)], &[HD; 2]);
        assert_eq!((placed[0].input, placed[1].input), (0, 1));
        assert!(placed[1].rect.width > 300.0, "{placed:?}");
        // There is room beside a small one, which is not covered either.
        let small = place(1, 500.0, 300.0, 160.0, 90.0);
        let placed = with(vec![small], &[HD; 3]);
        assert_eq!(placed[0], small);
        for (n, a) in placed.iter().enumerate() {
            for b in &placed[..n] {
                let (a, b) = (a.rect, b.rect);
                let is_apart = a.x + a.width <= b.x
                    || b.x + b.width <= a.x
                    || a.y + a.height <= b.y
                    || b.y + b.height <= a.y;
                assert!(is_apart, "{a:?} is on {b:?}");
            }
            assert!(a.rect.width >= 160.0, "{a:?}");
            assert_eq!(a.rect, a.rect.kept_on(STAGE));
        }
    }

    /// The table of the design, in which the stage is a picture in the pixels of the first video. There
    /// every edge is rounded to an even number.
    #[test]
    fn the_spiral_is_that_of_the_design() {
        type Row<'a> = (&'a [(u32, u32)], (f32, f32), f64, &'a [[f32; 4]]);
        const FULL_HD: (u32, u32) = (1920, 1080);
        const WIDE: (u32, u32) = (3440, 1440);
        const HD: (u32, u32) = (1280, 720);
        let table: [Row<'_>; 8] = [
            (
                &[FULL_HD],
                (1920.0, 1080.0),
                0.0,
                &[[0.0, 0.0, 1920.0, 1080.0]],
            ),
            (
                &[FULL_HD, WIDE],
                (3440.0, 2534.0),
                14.0,
                &[[0.0, 0.0, 3440.0, 1440.0], [760.0, 1454.0, 1920.0, 1080.0]],
            ),
            // It was scaled down to 4096 by 2160 pixels there, together with the gap.
            (
                &[(3840, 2160), HD],
                (3230.0, 2738.0),
                16.0 * 3230.0 / 3840.0,
                &[[0.0, 0.0, 3230.0, 1816.0], [808.0, 1830.0, 1614.0, 908.0]],
            ),
            (
                &[WIDE, FULL_HD, FULL_HD],
                (3440.0, 2418.0),
                14.0,
                &[
                    [0.0, 0.0, 3440.0, 1440.0],
                    [0.0, 1454.0, 1714.0, 964.0],
                    [1728.0, 1454.0, 1712.0, 964.0],
                ],
            ),
            (
                &[WIDE, FULL_HD, FULL_HD, HD],
                (3440.0, 2534.0),
                14.0,
                &[
                    [0.0, 0.0, 3440.0, 1440.0],
                    [184.0, 1454.0, 1920.0, 1080.0],
                    [2118.0, 1894.0, 1138.0, 640.0],
                    [2308.0, 1454.0, 758.0, 426.0],
                ],
            ),
            (
                &[(3840, 2160), WIDE, FULL_HD, FULL_HD, HD],
                (3222.0, 2746.0),
                16.0 * 3222.0 / 3840.0,
                &[
                    [0.0, 0.0, 3222.0, 1812.0],
                    [0.0, 1826.0, 2196.0, 920.0],
                    [2210.0, 2176.0, 1012.0, 570.0],
                    [2624.0, 1826.0, 598.0, 336.0],
                    [2210.0, 1882.0, 400.0, 224.0],
                ],
            ),
            (
                &[WIDE, FULL_HD, FULL_HD, HD, HD, (800, 600), (640, 480)],
                (3440.0, 2226.0),
                14.0,
                &[
                    [0.0, 0.0, 3440.0, 1440.0],
                    [0.0, 1454.0, 1374.0, 772.0],
                    [1388.0, 1454.0, 674.0, 380.0],
                    [2076.0, 1454.0, 676.0, 380.0],
                    [2766.0, 1454.0, 674.0, 380.0],
                    [1816.0, 1848.0, 506.0, 378.0],
                    [2506.0, 1848.0, 506.0, 378.0],
                ],
            ),
            (
                &[(1440, 2560), FULL_HD, HD],
                (3360.0, 2560.0),
                10.0,
                &[
                    [0.0, 0.0, 1440.0, 2560.0],
                    [1450.0, 380.0, 1910.0, 1074.0],
                    [1768.0, 1464.0, 1274.0, 716.0],
                ],
            ),
        ];
        for (sizes, (width, height), gap, wanted) in table {
            let by_rank: Vec<_> = ranks(sizes).into_iter().map(|n| sizes[n]).collect();
            let placed = Spiral::new(&by_rank).on(StageSize::new(width, height), gap);
            assert_eq!(placed.len(), wanted.len());
            for (area, wanted) in placed.iter().zip(wanted) {
                let got = [area.0, area.1, area.2, area.3];
                for (got, wanted) in got.iter().zip(wanted) {
                    let off = (got - f64::from(*wanted)).abs();
                    assert!(off <= 2.0, "{sizes:?}: {area:?} is not {wanted:?}");
                }
            }
        }
    }

    /// Numbers that look like chance and are the same every time.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = (self.0.wrapping_mul(6_364_136_223_846_793_005)).wrapping_add(1_442_695);
            (self.0 >> 33) as usize % sides
        }
    }

    #[test]
    fn automatic_layouts_fit_never_overlap_and_keep_order_and_shape() {
        const SIZES: [(u32, u32); 12] = [
            (3840, 2160),
            (3440, 1440),
            (5120, 1440),
            (1920, 1080),
            (1920, 1200),
            (1280, 720),
            (800, 600),
            (1000, 1000),
            (1080, 1920),
            (1440, 2560),
            (320, 1600),
            (64, 48),
        ];
        const STAGES: [StageSize; 5] = [
            StageSize::new(1280.0, 720.0),
            StageSize::new(900.0, 300.0),
            StageSize::new(420.0, 900.0),
            StageSize::new(3440.0, 1300.0),
            StageSize::new(90.0, 60.0),
        ];
        let mut dice = Dice(5);
        for round in 0..4000 {
            let count = 1 + round % 14;
            let sizes: Vec<_> = (0..count).map(|_| SIZES[dice.roll(SIZES.len())]).collect();
            let stage = STAGES[dice.roll(STAGES.len())];
            for mode in [
                Layout::Spiral,
                Layout::Rows,
                Layout::Grid,
                Layout::SideBySide,
            ] {
                let placed = layout(&mode, &sizes, stage);
                let case = format!("{mode:?} of {sizes:?} on {stage:?}: {placed:#?}");
                let order: Vec<_> = placed.iter().map(|place| place.input).collect();
                assert_eq!(order, ranks(&sizes), "{case}");
                assert_eq!(placed, layout(&mode, &sizes, stage), "{case}");

                let area = |rect: StageRect| rect.width * rect.height;
                let mut ends = (0.0_f32, 0.0_f32);
                for (n, Placed { input, rect }) in placed.iter().enumerate() {
                    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
                    ends = (ends.0.max(right), ends.1.max(bottom));
                    assert!(rect.width > 0.0 && rect.height > 0.0, "{case}");
                    assert!(rect.x >= -0.01 && rect.y >= -0.01, "{case}");
                    let is_in = right <= stage.width + 0.01 && bottom <= stage.height + 0.01;
                    assert!(is_in, "{case}");
                    let shape = f64::from(rect.width) / f64::from(rect.height);
                    assert!((shape / super::shape(sizes[*input]) - 1.0).abs() < 0.01);
                    for Placed { rect: other, .. } in &placed[n + 1..] {
                        let is_apart = right <= other.x + 0.01
                            || other.x + other.width <= rect.x + 0.01
                            || bottom <= other.y + 0.01
                            || other.y + other.height <= rect.y + 0.01;
                        assert!(is_apart, "{case}");
                        // Gaps, which do not shrink with the videos, make a small difference.
                        if n == 0 && matches!(mode, Layout::Spiral | Layout::Rows) {
                            assert!(area(*other) <= area(*rect) * 1.03, "{case}");
                        }
                    }
                }
                // But for the gaps, none looks larger than the one before it.
                if matches!(mode, Layout::Spiral) && count < MANY {
                    let by_rank: Vec<_> = order.iter().map(|input| sizes[*input]).collect();
                    let areas = Spiral::new(&by_rank).on(stage, 0.0);
                    let is_sorted = areas.is_sorted_by(|a, b| a.2 * a.3 >= b.2 * b.3 * 0.9999);
                    assert!(is_sorted, "{case}");
                }
                // As large as the stage lets it be.
                if !matches!(mode, Layout::Grid | Layout::Rows) {
                    let fills = |end: f32, side: f32| (end - side).abs() < 0.1;
                    let is_full = fills(ends.0, stage.width) || fills(ends.1, stage.height);
                    assert!(is_full, "{case}");
                }
            }
        }
    }

    #[test]
    fn rows_go_on_below_the_biggest() {
        let place = |count: usize| {
            let sizes = vec![(1920, 1080); count];
            let placed = layout(&Layout::Rows, &sizes, STAGE);
            let mut rows: Vec<(i32, usize)> = Vec::new();
            for Placed { rect, .. } in placed {
                match rows.last_mut() {
                    Some((y, count)) if *y == rect.y as i32 => *count += 1,
                    _ => rows.push((rect.y as i32, 1)),
                }
            }
            rows.into_iter().map(|(_, count)| count).collect::<Vec<_>>()
        };
        assert_eq!(place(1), [1]);
        assert_eq!(place(3), [1, 2]);
        assert_eq!(place(4), [1, 2, 1]);
        assert_eq!(place(5), [1, 2, 2]);
        assert_eq!(place(9), [1, 3, 3, 2]);
        // The real recording: the first is twice as high.
        let rects: Vec<_> = layout(&Layout::Rows, &REAL, STAGE)
            .into_iter()
            .map(|place| place.rect)
            .collect();
        assert!((rects[0].height - 2.0 * rects[1].height).abs() < 0.01);
        assert!((rects[1].y - rects[0].height - GAP).abs() < 0.01);
    }

    #[test]
    fn what_is_not_on_the_stage_is_put_there() {
        let place = |rect| Arrangement {
            stage: STAGE,
            places: vec![Placed { input: 0, rect }],
        };
        let on = |rect| place(rect).on(STAGE)[0].rect;
        let far = StageRect::new(5000.0, -80.0, 200.0, 100.0);
        assert_eq!(on(far), StageRect::new(1000.0, 0.0, 200.0, 100.0));
        let huge = StageRect::new(-3.0, 650.0, 1e9, 100.0);
        assert_eq!(on(huge), StageRect::new(0.0, 600.0, 1200.0, 100.0));
    }
}
