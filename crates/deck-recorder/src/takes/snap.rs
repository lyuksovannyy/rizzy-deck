//! Moving and resizing a video of a custom layout by hand. Pure, in the units of the stage.
//!
//! Every result is on the stage. The page keeps the rectangle from the beginning of a drag and gives how far
//! the pointer went since then, so that a video that snapped lets go again. For the arrow keys the reach is
//! zero.

use super::mosaic::{GAP, StageRect, StageSize};

/// How near a line has to be to pull a video in.
pub const SNAP_REACH: f32 = 6.0;
/// The smallest side a video can be given by hand.
pub const MIN_PLACE: f32 = 48.0;

/// The lines for one direction. A video is put beside another with the usual gap or without one, or in line
/// with it.
#[derive(Debug, Clone, PartialEq)]
struct Lines {
    room: f32,
    starts: Vec<f32>,
    middles: Vec<f32>,
    ends: Vec<f32>,
}

impl Lines {
    fn new(room: f32) -> Self {
        let middle = room / 2.0;
        Self {
            room,
            starts: vec![0.0, middle],
            middles: vec![middle],
            ends: vec![room, middle],
        }
    }

    fn add(&mut self, start: f32, length: f32) {
        let end = start + length;
        self.starts.extend([start, end + GAP, end]);
        self.middles.push(start + length / 2.0);
        self.ends.extend([end, start - GAP, start]);
    }

    /// Moves a stretch. Returns its start and the line it snapped to.
    fn moved(&self, start: f32, length: f32, reach: f32) -> (f32, Option<f32>) {
        let last = (self.room - length).max(0.0);
        let start = start.clamp(0.0, last);
        let all = [
            (start, &self.starts),
            (start + length / 2.0, &self.middles),
            (start + length, &self.ends),
        ];
        let found = all
            .into_iter()
            .filter_map(|(at, lines)| nearest(at, lines, reach))
            .map(|(way, line)| (start + way, way, line))
            .filter(|(start, ..)| (0.0..=last).contains(start))
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()));
        found.map_or((start, None), |(start, _, line)| (start, Some(line)))
    }

    /// Moves one end of a stretch by so much, not past the other one. Returns the new length and the line
    /// it snapped to.
    fn stretched(&self, side: Side, by: f32, reach: f32) -> (f32, Option<f32>) {
        let lengths = side.least..=side.room(self.room);
        let length = |at: f32| (at - side.fixed) * side.way;
        let at = side.fixed + side.way * side.length + by;
        let lines = if side.way > 0.0 {
            &self.ends
        } else {
            &self.starts
        };
        let held = length(at).max(*lengths.start()).min(*lengths.end());
        let found = nearest(side.fixed + side.way * held, lines, reach);
        match found.map(|(_, line)| (length(line), line)) {
            Some((length, line)) if lengths.contains(&length) => (length, Some(line)),
            _ => (held, None),
        }
    }
}

/// The nearest line and the way to it.
fn nearest(at: f32, lines: &[f32], reach: f32) -> Option<(f32, f32)> {
    let ways = lines.iter().map(|line| (line - at, *line));
    ways.filter(|(way, _)| reach > 0.0 && way.abs() <= reach)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

/// A stretch of which one end moves.
#[derive(Clone, Copy)]
struct Side {
    /// Where the other end is.
    fixed: f32,
    /// 1 if the end moves that is right or at the bottom, or -1.
    way: f32,
    length: f32,
    least: f32,
}

impl Side {
    fn new(start: f32, length: f32, side: i8) -> Self {
        let is_end = side > 0;
        Self {
            fixed: if is_end { start } else { start + length },
            way: if is_end { 1.0 } else { -1.0 },
            length,
            least: MIN_PLACE.min(length),
        }
    }

    /// The longest it can get.
    fn room(self, all: f32) -> f32 {
        let room = if self.way > 0.0 {
            all - self.fixed
        } else {
            self.fixed
        };
        room.max(self.length)
    }

    /// Where it starts with this length.
    fn start(self, length: f32) -> f32 {
        if self.way > 0.0 {
            self.fixed
        } else {
            (self.fixed - length).max(0.0)
        }
    }
}

/// The lines a video snaps to: the edges and the middle of the stage and of the other videos, and where it is
/// beside another with a [`GAP`] between them.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapLines {
    x: Lines,
    y: Lines,
}

impl SnapLines {
    /// For a video among `others`, which are the places of all others that are shown.
    pub fn new(stage: StageSize, others: impl IntoIterator<Item = StageRect>) -> Self {
        let mut lines = Self {
            x: Lines::new(stage.width),
            y: Lines::new(stage.height),
        };
        for other in others {
            lines.x.add(other.x, other.width);
            lines.y.add(other.y, other.height);
        }
        lines
    }

    fn stage(&self) -> StageSize {
        StageSize::new(self.x.room, self.y.room)
    }
}

/// The lines a video has snapped to, to be drawn over the stage.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SnapGuides {
    /// One from top to bottom.
    pub x: Option<f32>,
    /// One from left to right.
    pub y: Option<f32>,
}

/// One of the eight points that resize a video, by its direction from the middle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaceHandle {
    /// -1 for the left edge, 1 for the right one, 0 for neither.
    pub x: i8,
    /// -1 for the top edge, 1 for the bottom one, 0 for neither.
    pub y: i8,
}

impl PlaceHandle {
    /// All of them, clockwise from the top left.
    pub const ALL: [Self; 8] = [
        Self { x: -1, y: -1 },
        Self { x: 0, y: -1 },
        Self { x: 1, y: -1 },
        Self { x: 1, y: 0 },
        Self { x: 1, y: 1 },
        Self { x: 0, y: 1 },
        Self { x: -1, y: 1 },
        Self { x: -1, y: 0 },
    ];

    /// Whether it moves two edges.
    pub const fn is_corner(self) -> bool {
        self.x != 0 && self.y != 0
    }

    /// Where it is on a rectangle.
    pub fn on(self, rect: StageRect) -> (f32, f32) {
        let at = |start: f32, length: f32, side: i8| start + length * (f32::from(side) + 1.0) / 2.0;
        (
            at(rect.x, rect.width, self.x),
            at(rect.y, rect.height, self.y),
        )
    }
}

/// Moves a video. `reach` is how near a line has to be to pull it in, [`SNAP_REACH`] as a rule; zero turns
/// that off.
pub fn move_place(
    start: StageRect,
    by: (f32, f32),
    lines: &SnapLines,
    reach: f32,
) -> (StageRect, SnapGuides) {
    let start = start.kept_on(lines.stage());
    let (x, across) = lines.x.moved(start.x + by.0, start.width, reach);
    let (y, down) = lines.y.moved(start.y + by.1, start.height, reach);
    let guides = SnapGuides { x: across, y: down };
    (StageRect { x, y, ..start }, guides)
}

/// Resizes a video at a handle; the opposite edge or corner stays. A corner keeps the shape if `keep_shape`
/// is set.
pub fn resize_place(
    start: StageRect,
    handle: PlaceHandle,
    by: (f32, f32),
    keep_shape: bool,
    lines: &SnapLines,
    reach: f32,
) -> (StageRect, SnapGuides) {
    let start = start.kept_on(lines.stage());
    let across = Side::new(start.x, start.width, handle.x);
    let down = Side::new(start.y, start.height, handle.y);
    let (mut width, mut height) = (start.width, start.height);
    let mut guides = SnapGuides::default();
    if handle.x != 0 {
        (width, guides.x) = lines.x.stretched(across, by.0, reach);
    }
    if handle.y != 0 {
        (height, guides.y) = lines.y.stretched(down, by.1, reach);
    }
    if keep_shape && handle.is_corner() && start.width > 0.0 && start.height > 0.0 {
        let scales = (width / start.width, height / start.height);
        // The side that snapped leads, or else the one that was changed more.
        let across_leads = match (guides.x, guides.y) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => (scales.0 - 1.0).abs() >= (scales.1 - 1.0).abs(),
        };
        let most =
            (across.room(lines.x.room) / start.width).min(down.room(lines.y.room) / start.height);
        let least = (across.least / start.width).max(down.least / start.height);
        let scale = if across_leads { scales.0 } else { scales.1 };
        let scale = scale.max(least).min(most);
        let shaped = (start.width * scale, start.height * scale);
        if (shaped.0 - width).abs() > 0.5 {
            guides.x = None;
        }
        if (shaped.1 - height).abs() > 0.5 {
            guides.y = None;
        }
        (width, height) = shaped;
    }
    let mut rect = StageRect {
        width,
        height,
        ..start
    };
    if handle.x != 0 {
        rect.x = across.start(width);
    }
    if handle.y != 0 {
        rect.y = down.start(height);
    }
    (rect, guides)
}

/// Makes a video wider by so much, or narrower, with its shape and its middle, for the keys. At an edge of the
/// stage it is moved away from it, so that it can always grow until it is as wide or as high as the stage.
pub fn grow_place(start: StageRect, by: f32, stage: StageSize) -> StageRect {
    let start = start.kept_on(stage);
    if start.width <= 0.0 || start.height <= 0.0 {
        return start;
    }
    let most = (stage.width / start.width).min(stage.height / start.height);
    let least = (MIN_PLACE / start.width).max(MIN_PLACE / start.height);
    let scale = (1.0 + by / start.width).max(least.min(1.0)).min(most);
    let (width, height) = (start.width * scale, start.height * scale);
    let grown = StageRect {
        x: start.x + (start.width - width) / 2.0,
        y: start.y + (start.height - height) / 2.0,
        width,
        height,
    };
    grown.kept_on(stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: StageSize = StageSize::new(1000.0, 600.0);
    const OTHER: StageRect = StageRect::new(100.0, 100.0, 300.0, 200.0);
    const VIDEO: StageRect = StageRect::new(600.0, 330.0, 200.0, 100.0);

    fn lines() -> SnapLines {
        SnapLines::new(STAGE, [OTHER])
    }

    fn handle(x: i8, y: i8) -> PlaceHandle {
        PlaceHandle { x, y }
    }

    #[test]
    fn a_video_is_pulled_beside_another_and_stays_on_the_stage() {
        // Beside it with the gap, and in line with its top.
        let (rect, guides) = move_place(VIDEO, (-190.0, -226.0), &lines(), SNAP_REACH);
        assert_eq!((rect.x, rect.y), (406.0, 100.0));
        assert_eq!((guides.x, guides.y), (Some(406.0), Some(100.0)));
        // Without a gap.
        let (rect, _) = move_place(VIDEO, (-201.0, 0.0), &lines(), SNAP_REACH);
        assert_eq!(rect.x, 400.0);
        // In the middle of the stage, and past its edge.
        let (rect, guides) = move_place(VIDEO, (-203.0, 900.0), &lines(), 2.9);
        assert_eq!((rect.x, rect.y), (400.0 - 3.0, 500.0));
        assert_eq!((guides.x, guides.y), (None, Some(600.0)));
        // The arrow keys.
        let (rect, guides) = move_place(VIDEO, (1.0, 0.0), &lines(), 0.0);
        assert_eq!((rect.x, guides), (601.0, SnapGuides::default()));
    }

    #[test]
    fn an_edge_is_pulled_in_and_never_passes_the_opposite_one() {
        let (rect, guides) = resize_place(
            VIDEO,
            handle(-1, 0),
            (-190.0, 50.0),
            true,
            &lines(),
            SNAP_REACH,
        );
        assert_eq!(rect, StageRect::new(406.0, 330.0, 394.0, 100.0));
        assert_eq!((guides.x, guides.y), (Some(406.0), None));
        let (rect, _) = resize_place(VIDEO, handle(-1, 0), (900.0, 0.0), true, &lines(), 6.0);
        assert_eq!((rect.x, rect.width), (800.0 - MIN_PLACE, MIN_PLACE));
        let (rect, _) = resize_place(VIDEO, handle(0, 1), (0.0, 900.0), true, &lines(), 6.0);
        assert_eq!((rect.y, rect.height), (330.0, 270.0));
    }

    #[test]
    fn a_corner_keeps_the_shape() {
        let (rect, guides) = resize_place(VIDEO, handle(1, 1), (197.0, 0.0), true, &lines(), 6.0);
        assert_eq!(rect, StageRect::new(600.0, 330.0, 400.0, 200.0));
        assert_eq!(guides.x, Some(1000.0));
        // The bottom of the stage is reached first.
        let low = StageRect { y: 450.0, ..VIDEO };
        let (rect, _) = resize_place(low, handle(1, 1), (300.0, 0.0), true, &lines(), 0.0);
        assert_eq!(rect, StageRect::new(600.0, 450.0, 300.0, 150.0));
        let (rect, _) = resize_place(VIDEO, handle(-1, -1), (900.0, 900.0), true, &lines(), 0.0);
        assert_eq!(rect, StageRect::new(704.0, 382.0, 96.0, 48.0));
        let (rect, _) = resize_place(VIDEO, handle(1, 1), (10.0, 90.0), false, &lines(), 0.0);
        assert_eq!((rect.width, rect.height), (210.0, 190.0));
    }

    #[test]
    fn a_video_grows_wherever_it_is() {
        let grow = |start, by| grow_place(start, by, STAGE);
        assert_eq!(
            grow(VIDEO, 20.0),
            StageRect::new(590.0, 325.0, 220.0, 110.0)
        );
        assert_eq!(grow(grow(VIDEO, 20.0), -20.0), VIDEO);
        // In a corner it goes to the only sides that have room.
        let corner = StageRect::new(800.0, 500.0, 200.0, 100.0);
        assert_eq!(
            grow(corner, 20.0),
            StageRect::new(780.0, 490.0, 220.0, 110.0)
        );
        assert_eq!(
            grow(corner, 5000.0),
            StageRect::new(0.0, 100.0, 1000.0, 500.0)
        );
        assert_eq!(grow(VIDEO, -5000.0).height, MIN_PLACE);
        let whole = StageRect::new(0.0, 100.0, 1000.0, 500.0);
        assert_eq!(grow(whole, 10.0), whole);
    }

    #[test]
    fn whatever_the_pointer_does_the_video_is_on_the_stage() {
        let ways = [-5000.0, -333.0, -3.0, 0.0, 7.0, 480.0, 5000.0];
        let starts = [
            VIDEO,
            OTHER,
            StageRect::new(-50.0, 580.0, 3000.0, 20.0),
            StageRect::new(998.0, 0.0, 2.0, 600.0),
        ];
        for start in starts {
            for by in ways.iter().flat_map(|x| ways.map(|y| (*x, y))) {
                let mut all = vec![move_place(start, by, &lines(), SNAP_REACH).0];
                for (handle, keep) in PlaceHandle::ALL
                    .iter()
                    .flat_map(|h| [(*h, true), (*h, false)])
                {
                    all.push(resize_place(start, handle, by, keep, &lines(), SNAP_REACH).0);
                }
                for rect in all {
                    let case = format!("{start:?} by {by:?}: {rect:?}");
                    assert!(rect.width > 0.0 && rect.height > 0.0, "{case}");
                    assert!(rect.x >= 0.0 && rect.x + rect.width <= 1000.01, "{case}");
                    assert!(rect.y >= 0.0 && rect.y + rect.height <= 600.01, "{case}");
                }
            }
        }
    }

    #[test]
    fn handles_are_on_the_edges() {
        assert_eq!(handle(-1, 1).on(VIDEO), (600.0, 430.0));
        assert_eq!(handle(0, -1).on(VIDEO), (700.0, 330.0));
    }
}
