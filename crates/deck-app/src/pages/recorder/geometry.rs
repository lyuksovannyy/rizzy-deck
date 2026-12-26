//! Moving, resizing and cropping of scene items, in canvas pixels.

use deck_recorder::{Crop, FitMode, ItemSize, Position, Rotation, SceneItem};

/// The smallest side an item can be given with the mouse.
pub const MIN_SIDE: f32 = 16.0;
/// The part of a source that a crop always leaves.
const MIN_VISIBLE: f32 = 0.02;

/// The largest place for a picture of this shape in an area, in the middle, with `margin` left free on
/// every side. It is never outside of the area, however small that is.
pub fn fitted(area: (f32, f32), shape: (f32, f32), margin: f32) -> Rect {
    let across = (area.0 - 2.0 * margin).max(0.0);
    let down = (area.1 - 2.0 * margin).max(0.0);
    let ratio = shape.0 / shape.1;
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        16.0 / 9.0
    };
    let (width, height) = if across / ratio <= down {
        (across, across / ratio)
    } else {
        (down * ratio, down)
    };
    Rect::new(
        ((area.0 - width) / 2.0).max(0.0),
        ((area.1 - height) / 2.0).max(0.0),
        width,
        height,
    )
}

/// How high the area of a picture of this shape is in a column: what the picture takes at the whole
/// width, but at most `most`, and not less than a look at it needs, if the column has that.
pub fn area_height(across: f32, shape: (f32, f32), margin: f32, most: f32, room: f32) -> f32 {
    /// Less than this shows nothing.
    const LEAST: f32 = 112.0;
    let wanted = (across - 2.0 * margin).max(0.0) * shape.1 / shape.0.max(1.0) + 2.0 * margin;
    wanted.min(most.max(LEAST)).min(room).max(0.0)
}

/// The box of an item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn of(item: &SceneItem) -> Self {
        Self::new(
            item.position.x,
            item.position.y,
            item.size.width,
            item.size.height,
        )
    }

    pub fn write_to(self, item: &mut SceneItem) {
        item.position = Position {
            x: self.x,
            y: self.y,
        };
        item.size = ItemSize {
            width: self.width,
            height: self.height,
        };
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    /// The part of it that is inside of `outer`. What is wholly outside becomes a line at the edge it is
    /// nearest to.
    pub fn within(self, outer: Self) -> Self {
        let cut = |start: f32, length: f32, from: f32, room: f32| {
            let start_in = start.clamp(from, from + room);
            (
                start_in,
                (start + length).clamp(from, from + room) - start_in,
            )
        };
        let (x, width) = cut(self.x, self.width, outer.x, outer.width);
        let (y, height) = cut(self.y, self.height, outer.y, outer.height);
        Self::new(x, y, width, height)
    }

    /// Whole pixels, so that the fields of the inspector stay readable.
    fn rounded(self) -> Self {
        let (right, bottom) = (self.x + self.width, self.y + self.height);
        let (x, y) = (self.x.round(), self.y.round());
        Self::new(x, y, right.round() - x, bottom.round() - y)
    }
}

/// One of the eight points that resize an item, by the direction from the middle of its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle {
    pub x: i8,
    pub y: i8,
}

impl Handle {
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

    pub const fn is_corner(self) -> bool {
        self.x != 0 && self.y != 0
    }

    /// Where it is on a box.
    pub fn on(self, rect: Rect) -> (f32, f32) {
        let at = |start: f32, length: f32, side: i8| start + length * (f32::from(side) + 1.0) / 2.0;
        (
            at(rect.x, rect.width, self.x),
            at(rect.y, rect.height, self.y),
        )
    }

    pub const fn name(self) -> &'static str {
        match (self.x, self.y) {
            (-1, -1) => "top-left",
            (0, -1) => "top",
            (1, -1) => "top-right",
            (1, 0) => "right",
            (1, 1) => "bottom-right",
            (0, 1) => "bottom",
            (-1, 1) => "bottom-left",
            _ => "left",
        }
    }
}

/// The lines things snap to: the edges and the middle of the canvas and of the other items.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapLines {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
}

impl SnapLines {
    pub fn new(canvas: (f32, f32), others: impl IntoIterator<Item = Rect>) -> Self {
        let mut lines = Self {
            x: vec![0.0, canvas.0 / 2.0, canvas.0],
            y: vec![0.0, canvas.1 / 2.0, canvas.1],
        };
        for other in others {
            lines
                .x
                .extend([other.x, other.x + other.width / 2.0, other.x + other.width]);
            lines.y.extend([
                other.y,
                other.y + other.height / 2.0,
                other.y + other.height,
            ]);
        }
        lines
    }
}

/// The lines something has snapped to.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Guides {
    pub x: Option<f32>,
    pub y: Option<f32>,
}

/// The shortest way from one of `points` to one of `lines` that is not longer than `reach`, and the
/// line it leads to.
fn snap(points: &[f32], lines: &[f32], reach: f32) -> Option<(f32, f32)> {
    points
        .iter()
        .flat_map(|point| lines.iter().map(move |line| (line - point, *line)))
        .filter(|(way, _)| way.abs() <= reach)
        .min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
}

/// Moves a box. `reach` is how near a line has to be to pull it in; zero turns that off.
pub fn moved(start: Rect, by: (f32, f32), lines: &SnapLines, reach: f32) -> (Rect, Guides) {
    let mut rect = Rect {
        x: start.x + by.0,
        y: start.y + by.1,
        ..start
    };
    let mut guides = Guides::default();
    if reach > 0.0 {
        let points = |at: f32, length: f32| [at, at + length / 2.0, at + length];
        if let Some((way, line)) = snap(&points(rect.x, rect.width), &lines.x, reach) {
            rect.x += way;
            guides.x = Some(line);
        }
        if let Some((way, line)) = snap(&points(rect.y, rect.height), &lines.y, reach) {
            rect.y += way;
            guides.y = Some(line);
        }
    }
    (rect.rounded(), guides)
}

/// Moves one end of the stretch from `start` to `start + length` to `to`, not past the other end.
fn stretch(start: f32, length: f32, side: i8, to: f32) -> (f32, f32) {
    if side > 0 {
        (start, (to - start).max(MIN_SIDE))
    } else {
        let end = start + length;
        let length = (end - to).max(MIN_SIDE);
        (end - length, length)
    }
}

/// Resizes a box at a handle. A corner keeps the shape if `keep_shape` is set.
pub fn resized(
    start: Rect,
    handle: Handle,
    by: (f32, f32),
    keep_shape: bool,
    lines: &SnapLines,
    reach: f32,
) -> (Rect, Guides) {
    let corner = handle.on(start);
    let mut to = (corner.0 + by.0, corner.1 + by.1);
    let mut guides = Guides::default();
    if reach > 0.0 {
        if handle.x != 0
            && let Some((way, line)) = snap(&[to.0], &lines.x, reach)
        {
            to.0 += way;
            guides.x = Some(line);
        }
        if handle.y != 0
            && let Some((way, line)) = snap(&[to.1], &lines.y, reach)
        {
            to.1 += way;
            guides.y = Some(line);
        }
    }
    let mut rect = start;
    if handle.x != 0 {
        (rect.x, rect.width) = stretch(start.x, start.width, handle.x, to.0);
    }
    if handle.y != 0 {
        (rect.y, rect.height) = stretch(start.y, start.height, handle.y, to.1);
    }
    if keep_shape && handle.is_corner() && start.width > 0.0 && start.height > 0.0 {
        // The side that was changed more leads, and only its line counts, unless the other one
        // happens to end at its line as well.
        let (across, down) = (rect.width / start.width, rect.height / start.height);
        let least = (MIN_SIDE / start.width).max(MIN_SIDE / start.height);
        let across_leads = match (guides.x, guides.y) {
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => (across - 1.0).abs() >= (down - 1.0).abs(),
        };
        let scale = if across_leads { across } else { down }.max(least);
        let (width, height) = (start.width * scale, start.height * scale);
        if (width - rect.width).abs() > 0.5 {
            guides.x = None;
        }
        if (height - rect.height).abs() > 0.5 {
            guides.y = None;
        }
        if handle.x < 0 {
            rect.x = start.x + start.width - width;
        }
        if handle.y < 0 {
            rect.y = start.y + start.height - height;
        }
        (rect.width, rect.height) = (width, height);
    }
    (rect.rounded(), guides)
}

/// A side of a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

impl Side {
    /// The side of the source that is seen at this side of the item.
    fn in_source(self, item: &SceneItem) -> Self {
        use Side::{Bottom, Left, Right, Top};
        // Clockwise from the left, so that a turn is a step.
        const ROUND: [Side; 4] = [Left, Top, Right, Bottom];
        let at = ROUND.iter().position(|side| *side == self).unwrap_or(0);
        let turns = match item.rotation {
            Rotation::None => 0,
            Rotation::Quarter => 1,
            Rotation::Half => 2,
            Rotation::ThreeQuarters => 3,
        };
        let upright = ROUND[(at + 4 - turns) % 4];
        match upright {
            Left if item.flip.horizontal => Right,
            Right if item.flip.horizontal => Left,
            Top if item.flip.vertical => Bottom,
            Bottom if item.flip.vertical => Top,
            side => side,
        }
    }

    fn of(self, crop: &mut Crop) -> &mut f32 {
        match self {
            Self::Left => &mut crop.left,
            Self::Top => &mut crop.top,
            Self::Right => &mut crop.right,
            Self::Bottom => &mut crop.bottom,
        }
    }

    /// The part of the source between the crops of this side and the opposite one.
    fn visible(self, crop: &Crop) -> f32 {
        let cut = match self {
            Self::Left | Self::Right => crop.left + crop.right,
            Self::Top | Self::Bottom => crop.top + crop.bottom,
        };
        (1.0 - cut).max(MIN_VISIBLE)
    }
}

/// Makes the box of an item end where its picture does, without a change to what is seen, so that
/// its handles are at the edges of the picture. `source` is the size of the source.
fn tightened(mut item: SceneItem, source: (f32, f32)) -> SceneItem {
    let across = source.0 * Side::Left.visible(&item.crop);
    let down = source.1 * Side::Top.visible(&item.crop);
    let (width, height) = match item.rotation {
        Rotation::None | Rotation::Half => (across, down),
        Rotation::Quarter | Rotation::ThreeQuarters => (down, across),
    };
    if width <= 0.0 || height <= 0.0 {
        return item;
    }
    let rect = Rect::of(&item);
    let (by_width, by_height) = (rect.width / width, rect.height / height);
    match item.fit {
        FitMode::Stretch => {}
        FitMode::Contain => {
            let scale = by_width.min(by_height);
            let (width, height) = (width * scale, height * scale);
            Rect::new(
                rect.x + (rect.width - width) / 2.0,
                rect.y + (rect.height - height) / 2.0,
                width,
                height,
            )
            .write_to(&mut item);
        }
        FitMode::Cover => {
            let scale = by_width.max(by_height);
            // What the box hides becomes part of the crop.
            let hidden = [
                (Side::Left, 1.0 - rect.width / (width * scale)),
                (Side::Right, 1.0 - rect.width / (width * scale)),
                (Side::Top, 1.0 - rect.height / (height * scale)),
                (Side::Bottom, 1.0 - rect.height / (height * scale)),
            ];
            let before = item.crop;
            for (side, part) in hidden {
                let side = side.in_source(&item);
                *side.of(&mut item.crop) += side.visible(&before) * part.max(0.0) / 2.0;
            }
        }
    }
    item
}

/// Gives the box of an item the shape of its picture, which is `source` pixels large.
pub fn shape(item: &mut SceneItem, source: (u32, u32)) {
    if item.fit == FitMode::Contain {
        let source = (source.0 as f32, source.1 as f32);
        *item = tightened(item.clone(), source);
        Rect::of(item).rounded().write_to(item);
    }
}

/// Cuts something off an item at a handle, or brings it back. The rest of the picture stays where
/// it is. `source` is the size of the source, if it is known.
pub fn cropped(
    start: &SceneItem,
    handle: Handle,
    by: (f32, f32),
    source: Option<(f32, f32)>,
) -> SceneItem {
    let mut item = match source {
        Some(source) => tightened(start.clone(), source),
        None => start.clone(),
    };
    let mut rect = Rect::of(&item);
    let mut cut = |seen: Side, length: f32, inward: f32| -> f32 {
        let side = seen.in_source(&item);
        let visible = side.visible(&item.crop);
        let per_pixel = visible / length.max(1.0);
        let crop = side.of(&mut item.crop);
        let most = *crop + visible - MIN_VISIBLE.min(visible);
        let new = (*crop + inward * per_pixel).clamp(0.0, most);
        let went = (new - *crop) / per_pixel;
        *crop = new;
        went
    };
    if handle.x != 0 {
        let (side, inward) = if handle.x < 0 {
            (Side::Left, by.0)
        } else {
            (Side::Right, -by.0)
        };
        let went = cut(side, rect.width, inward);
        rect.width -= went;
        if handle.x < 0 {
            rect.x += went;
        }
    }
    if handle.y != 0 {
        let (side, inward) = if handle.y < 0 {
            (Side::Top, by.1)
        } else {
            (Side::Bottom, -by.1)
        };
        let went = cut(side, rect.height, inward);
        rect.height -= went;
        if handle.y < 0 {
            rect.y += went;
        }
    }
    rect.write_to(&mut item);
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::color::Rgb;
    use deck_recorder::{Flip, SourceSpec};

    const CANVAS: (f32, f32) = (1920.0, 1080.0);

    fn item(rect: Rect) -> SceneItem {
        let color = SourceSpec::Color {
            color: Rgb::new(0, 0, 0),
        };
        SceneItem::new(color, rect.x, rect.y, rect.width, rect.height)
    }

    fn handle(x: i8, y: i8) -> Handle {
        Handle { x, y }
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.01, "{a} is not {b}");
    }

    #[test]
    fn a_canvas_never_leaves_its_area() {
        let shapes = [
            (1920.0, 1080.0),
            (3440.0, 1440.0),
            (1440.0, 1080.0),
            (1080.0, 1920.0),
            (16384.0, 16.0),
            (16.0, 16384.0),
            (0.0, 0.0),
        ];
        let sides = [0.0, 1.0, 15.0, 90.0, 300.5, 591.0, 1280.0, 3440.0];
        for shape in shapes {
            for (across, down) in sides.iter().flat_map(|a| sides.map(|b| (*a, b))) {
                let place = fitted((across, down), shape, 12.0);
                let case = format!("{shape:?} in {across} x {down}: {place:?}");
                assert!(place.x >= 0.0 && place.y >= 0.0, "{case}");
                assert!(place.width >= 0.0 && place.height >= 0.0, "{case}");
                assert!(place.x + place.width <= across + 0.01, "{case}");
                assert!(place.y + place.height <= down + 0.01, "{case}");
                if across < 40.0 || down < 40.0 {
                    continue;
                }
                // It touches the margin on two sides and has its shape.
                let touches = (place.x - 12.0).abs() < 0.01 || (place.y - 12.0).abs() < 0.01;
                assert!(touches, "{case}");
                if shape.1 > 0.0 {
                    let ratio = place.width / place.height;
                    assert!((ratio * shape.1 / shape.0 - 1.0).abs() < 0.01, "{case}");
                }
            }
        }
    }

    #[test]
    fn the_area_of_the_canvas_leaves_room_below() {
        let wide = (1920.0, 1080.0);
        // As high as the picture is, and not higher.
        assert_eq!(area_height(664.0, wide, 12.0, 600.0, 900.0), 384.0);
        assert_eq!(area_height(664.0, wide, 12.0, 300.0, 900.0), 300.0);
        assert_eq!(
            area_height(664.0, (1080.0, 1920.0), 12.0, 300.0, 900.0),
            300.0
        );
        assert_eq!(area_height(664.0, wide, 12.0, -20.0, 900.0), 112.0);
        assert_eq!(area_height(664.0, wide, 12.0, -20.0, 60.0), 60.0);
    }

    #[test]
    fn what_goes_over_the_canvas_is_marked_at_its_edge() {
        let canvas = Rect::new(-10.0, -10.0, 1940.0, 1100.0);
        let inside = Rect::new(100.0, 50.0, 400.0, 300.0);
        assert_eq!(inside.within(canvas), inside);
        let larger = Rect::new(-768.0, -432.0, 3456.0, 1944.0);
        assert_eq!(larger.within(canvas), canvas);
        let over_one_side = Rect::new(1800.0, 50.0, 400.0, 300.0);
        assert_eq!(
            over_one_side.within(canvas),
            Rect::new(1800.0, 50.0, 130.0, 300.0)
        );
        let away = Rect::new(3000.0, 50.0, 400.0, 300.0);
        assert_eq!(away.within(canvas), Rect::new(1930.0, 50.0, 0.0, 300.0));
    }

    #[test]
    fn moving_snaps_to_edges_and_the_middle() {
        let lines = SnapLines::new(CANVAS, []);
        let start = Rect::new(100.0, 100.0, 200.0, 100.0);
        let (rect, guides) = moved(start, (-95.0, 50.0), &lines, 10.0);
        assert_eq!(rect, Rect::new(0.0, 150.0, 200.0, 100.0));
        assert_eq!(guides.x, Some(0.0));
        assert_eq!(guides.y, None);
        let (rect, guides) = moved(start, (763.0, 394.0), &lines, 10.0);
        assert_eq!(rect, Rect::new(860.0, 490.0, 200.0, 100.0));
        assert_eq!((guides.x, guides.y), (Some(960.0), Some(540.0)));
        let (rect, guides) = moved(start, (-95.0, 50.0), &lines, 0.0);
        assert_eq!((rect.x, guides), (5.0, Guides::default()));
    }

    #[test]
    fn moving_snaps_to_other_items() {
        let lines = SnapLines::new(CANVAS, [Rect::new(400.0, 300.0, 100.0, 100.0)]);
        let start = Rect::new(0.0, 0.0, 50.0, 50.0);
        let (rect, _) = moved(start, (506.0, 297.0), &lines, 10.0);
        assert_eq!((rect.x, rect.y), (500.0, 300.0));
    }

    #[test]
    fn corners_keep_the_shape_and_the_opposite_corner() {
        let lines = SnapLines::new(CANVAS, []);
        let start = Rect::new(200.0, 200.0, 400.0, 200.0);
        let (rect, _) = resized(start, handle(-1, -1), (100.0, 0.0), true, &lines, 0.0);
        assert_eq!(rect, Rect::new(300.0, 250.0, 300.0, 150.0));
        let (rect, _) = resized(start, handle(1, 1), (100.0, 0.0), false, &lines, 0.0);
        assert_eq!(rect, Rect::new(200.0, 200.0, 500.0, 200.0));
    }

    #[test]
    fn a_resized_side_snaps_and_never_turns_inside_out() {
        let lines = SnapLines::new(CANVAS, []);
        let start = Rect::new(200.0, 200.0, 400.0, 200.0);
        let (rect, guides) = resized(start, handle(1, 0), (1315.0, 9.0), true, &lines, 10.0);
        assert_eq!(rect, Rect::new(200.0, 200.0, 1720.0, 200.0));
        assert_eq!(guides.x, Some(1920.0));
        let (rect, _) = resized(start, handle(-1, 0), (900.0, 0.0), true, &lines, 0.0);
        assert_eq!((rect.x, rect.width), (600.0 - MIN_SIDE, MIN_SIDE));
        let (rect, _) = resized(start, handle(1, 1), (-900.0, -900.0), true, &lines, 0.0);
        assert!(rect.width >= MIN_SIDE && rect.height >= MIN_SIDE);
    }

    #[test]
    fn a_crop_leaves_the_rest_in_place() {
        let start = item(Rect::new(100.0, 100.0, 400.0, 200.0));
        let cut = cropped(&start, handle(-1, 0), (100.0, 0.0), Some((800.0, 400.0)));
        near(cut.crop.left, 0.25);
        assert_eq!(Rect::of(&cut), Rect::new(200.0, 100.0, 300.0, 200.0));
        // And back again, but not further than the picture goes.
        let back = cropped(&cut, handle(-1, 0), (-500.0, 0.0), Some((800.0, 400.0)));
        near(back.crop.left, 0.0);
        near(back.position.x, 100.0);
        near(back.size.width, 400.0);
    }

    #[test]
    fn a_crop_always_leaves_something() {
        let start = item(Rect::new(0.0, 0.0, 400.0, 200.0));
        let cut = cropped(&start, handle(1, 0), (-900.0, 0.0), Some((800.0, 400.0)));
        near(cut.crop.right, 1.0 - MIN_VISIBLE);
        assert!(cut.size.width > 0.0);
    }

    #[test]
    fn a_crop_starts_at_the_picture_not_at_the_bars_beside_it() {
        // A wide picture in a square box has 100 empty pixels above and below.
        let start = item(Rect::new(0.0, 0.0, 400.0, 400.0));
        let cut = cropped(&start, handle(0, -1), (0.0, 50.0), Some((800.0, 400.0)));
        near(cut.crop.top, 0.25);
        assert_eq!(Rect::of(&cut), Rect::new(0.0, 150.0, 400.0, 150.0));
    }

    #[test]
    fn what_cover_hides_becomes_part_of_the_crop() {
        let mut start = item(Rect::new(0.0, 0.0, 400.0, 400.0));
        start.fit = FitMode::Cover;
        let cut = cropped(&start, handle(0, 1), (0.0, -100.0), Some((800.0, 400.0)));
        near(cut.crop.left, 0.25);
        near(cut.crop.right, 0.25);
        near(cut.crop.bottom, 0.25);
        assert_eq!(Rect::of(&cut), Rect::new(0.0, 0.0, 400.0, 300.0));
    }

    #[test]
    fn a_crop_follows_rotation_and_flip() {
        let source = Some((400.0, 400.0));
        let mut start = item(Rect::new(0.0, 0.0, 400.0, 400.0));
        start.rotation = Rotation::Quarter;
        // A quarter clockwise brings the left side of the source to the top.
        let cut = cropped(&start, handle(0, -1), (0.0, 100.0), source);
        near(cut.crop.left, 0.25);
        start.flip = Flip {
            horizontal: true,
            vertical: false,
        };
        let cut = cropped(&start, handle(0, -1), (0.0, 100.0), source);
        near(cut.crop.right, 0.25);
        start.rotation = Rotation::Half;
        start.flip = Flip::default();
        let cut = cropped(&start, handle(-1, 0), (100.0, 0.0), source);
        near(cut.crop.right, 0.25);
    }
}
