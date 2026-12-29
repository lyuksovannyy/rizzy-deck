//! What is drawn on a picture: arrows, lines, shapes and text.
//!
//! Places and sizes are in pixels of the upright original. The marks are drawn when the picture has its new size, so
//! they are sharp, and text is level and never mirrored, however the picture was turned.

use super::{Affine, Place};
use deck_core::color::Rgb;
use deck_recorder::{TextSource, draw_letters, letters_room};
use image::RgbaImage;
use resvg::tiny_skia::{
    FillRule, LineCap, LineJoin, Mask, Path, PathBuilder, Rect, Stroke, Transform,
};
use serde::{Deserialize, Serialize};

/// The smallest letters, in pixels of the original.
pub const LEAST_LETTERS: f32 = 4.0;
/// The largest ones in the new picture. One letter takes the square of this in memory.
const MOST_LETTERS: f32 = 6000.0;
/// The most of a text that is drawn, in letters. Only a file that somebody else wrote has more.
const MOST_TEXT: usize = 5000;
/// Nothing is drawn that reaches this far out, in pixels of the new picture. Only a file that somebody else wrote has it.
const FARTHEST: f32 = 200_000.0;
/// How long the head of an arrow is, and how far it reaches to each side, for a line that is one wide.
const HEAD: (f32, f32) = (4.6, 2.3);

/// Something that is drawn on a picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    /// What it is, and where.
    pub shape: Shape,
    /// The color of all of it.
    pub color: Rgb,
    /// How wide its lines are. Text has none.
    pub width: f32,
}

/// What a mark is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// The way of the pointer.
    Pen(Vec<Place>),
    /// From one place to another.
    Line(Place, Place),
    /// The same, with a head at the second one.
    Arrow(Place, Place),
    /// The four sides.
    Rectangle(Frame),
    /// The line around it.
    Ellipse(Frame),
    /// Words.
    Text(Words),
}

/// The box around a shape.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    /// Its middle.
    pub center: Place,
    /// Its width and height, before it is tilted.
    pub size: (f32, f32),
    /// How far it is turned clockwise around its middle, in degrees. One that is drawn on a picture that was
    /// straightened is level there, and not in the original.
    #[serde(default)]
    pub tilt: f32,
}

/// A text on a picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Words {
    /// The middle of it, which stays where it is when the picture is turned.
    pub center: Place,
    /// The text; lines are split at line breaks.
    pub text: String,
    /// The size of its letters.
    pub height: f32,
    /// Whether they are bold.
    #[serde(default)]
    pub bold: bool,
}

impl Frame {
    /// The place that is this far from the middle, from -1 at the left and above to 1 at the right and below.
    pub fn at(&self, (across, down): (f32, f32)) -> Place {
        let (sin, cos) = self.tilt.to_radians().sin_cos();
        let (x, y) = (across * self.size.0 / 2.0, down * self.size.1 / 2.0);
        (
            self.center.0 + x * cos - y * sin,
            self.center.1 + x * sin + y * cos,
        )
    }

    /// A place as it is seen from the middle, along the sides.
    fn seen(&self, at: Place) -> (f32, f32) {
        let (sin, cos) = self.tilt.to_radians().sin_cos();
        let (x, y) = (at.0 - self.center.0, at.1 - self.center.1);
        (x * cos + y * sin, y * cos - x * sin)
    }

    /// Whether the place is in it, or this near to it.
    pub fn has(&self, at: Place, reach: f32) -> bool {
        let (x, y) = self.seen(at);
        x.abs() <= self.size.0 / 2.0 + reach && y.abs() <= self.size.1 / 2.0 + reach
    }

    /// Whether the place is this near to its sides.
    fn has_side(&self, at: Place, reach: f32) -> bool {
        let (x, y) = self.seen(at);
        let (width, height) = (self.size.0 / 2.0, self.size.1 / 2.0);
        self.has(at, reach) && (x.abs() >= width - reach || y.abs() >= height - reach)
    }

    /// The same for the ellipse in it.
    fn has_round(&self, at: Place, reach: f32) -> bool {
        let (x, y) = self.seen(at);
        let is_in = |grown: f32| {
            let (width, height) = (self.size.0 / 2.0 + grown, self.size.1 / 2.0 + grown);
            width > 0.0 && height > 0.0 && (x / width).hypot(y / height) <= 1.0
        };
        is_in(reach) && !is_in(-reach)
    }
}

impl Words {
    fn source(&self, color: Rgb) -> TextSource {
        TextSource {
            text: self.text.chars().take(MOST_TEXT).collect(),
            bold: self.bold,
            color,
            ..TextSource::default()
        }
    }

    /// How much room it takes for each pixel of the size of its letters. Blocks for a second the first time, while
    /// the fonts of the system are looked for. `None` if there is no font.
    pub fn room(&self) -> Option<(f32, f32)> {
        const LETTERS: f32 = 100.0;
        let (width, height) = letters_room(&self.source(Rgb::default()), LETTERS)?;
        Some((width / LETTERS, height / LETTERS))
    }
}

/// How far a place is from the line between two others.
fn distance(at: Place, (from, to): (Place, Place)) -> f32 {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let length = x * x + y * y;
    let share = match length > 0.0 {
        true => ((at.0 - from.0) * x + (at.1 - from.1) * y) / length,
        false => 0.0,
    };
    let share = share.clamp(0.0, 1.0);
    (at.0 - from.0 - x * share).hypot(at.1 - from.1 - y * share)
}

impl Mark {
    /// Moves it.
    pub fn move_by(&mut self, (x, y): (f32, f32)) {
        let go = |place: &mut Place| *place = (place.0 + x, place.1 + y);
        match &mut self.shape {
            Shape::Pen(places) => places.iter_mut().for_each(go),
            Shape::Line(from, to) | Shape::Arrow(from, to) => [from, to].into_iter().for_each(go),
            Shape::Rectangle(frame) | Shape::Ellipse(frame) => go(&mut frame.center),
            Shape::Text(words) => go(&mut words.center),
        }
    }

    /// Whether there is something of it at this place, or this near to it. What is within an empty shape is not.
    /// `text` is the box of its text.
    pub fn is_at(&self, at: Place, reach: f32, text: Option<Frame>) -> bool {
        let reach = reach + self.width / 2.0;
        match &self.shape {
            Shape::Pen(places) => match &places[..] {
                [one] => distance(at, (*one, *one)) <= reach,
                places => {
                    let mut lines = places.windows(2);
                    lines.any(|line| distance(at, (line[0], line[1])) <= reach)
                }
            },
            Shape::Line(from, to) | Shape::Arrow(from, to) => distance(at, (*from, *to)) <= reach,
            Shape::Rectangle(frame) => frame.has_side(at, reach),
            Shape::Ellipse(frame) => frame.has_round(at, reach),
            Shape::Text(_) => text.is_some_and(|frame| frame.has(at, 0.0)),
        }
    }

    /// Draws it. `places` says where the places of the original are in `picture`.
    pub(super) fn draw(&self, picture: &mut RgbaImage, places: &Affine) {
        if let Shape::Text(words) = &self.shape {
            return self.write(words, picture, places);
        }
        let width = (self.width * places.scale()).clamp(0.1, 10_000.0);
        let paths = self.paths(places, width);
        fill(picture, &paths, self.color);
    }

    fn write(&self, words: &Words, picture: &mut RgbaImage, places: &Affine) {
        let size = words.height * places.scale();
        if !size.is_finite() {
            return;
        }
        let size = size.clamp(1.0, MOST_LETTERS);
        let source = words.source(self.color);
        let Some(room) = letters_room(&source, size) else {
            return;
        };
        let (x, y) = places.at(words.center);
        // A wild number becomes one that is outside.
        let left = (x - room.0 / 2.0).round() as i32;
        let top = (y - room.1 / 2.0).round() as i32;
        let (width, height) = picture.dimensions();
        draw_letters(&source, size, |x, y, [r, g, b, alpha]| {
            let x = u32::try_from(left.saturating_add(x)).unwrap_or(u32::MAX);
            let y = u32::try_from(top.saturating_add(y)).unwrap_or(u32::MAX);
            if alpha > 0 && x < width && y < height {
                put(&mut picture.get_pixel_mut(x, y).0, [r, g, b], alpha);
            }
        });
    }

    /// What is to be filled, in pixels of the new picture. `width` is that of the lines there.
    fn paths(&self, places: &Affine, width: f32) -> Vec<Path> {
        let mut path = PathBuilder::new();
        let mut stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        match &self.shape {
            Shape::Pen(all) => {
                let all: Vec<Place> = all.iter().map(|place| places.at(*place)).collect();
                match all[..] {
                    [] => return Vec::new(),
                    [one] => return dot(one, width),
                    [first, .., last] => {
                        path.move_to(first.0, first.1);
                        // Round where the pointer has told of corners only.
                        for two in all[1..].windows(2) {
                            let (at, next) = (two[0], two[1]);
                            let middle = (f32::midpoint(at.0, next.0), f32::midpoint(at.1, next.1));
                            path.quad_to(at.0, at.1, middle.0, middle.1);
                        }
                        path.line_to(last.0, last.1);
                    }
                }
            }
            Shape::Line(from, to) => {
                let (from, to) = (places.at(*from), places.at(*to));
                if from == to {
                    return dot(from, width);
                }
                path.move_to(from.0, from.1);
                path.line_to(to.0, to.1);
            }
            Shape::Arrow(from, to) => return arrow(places.at(*from), places.at(*to), width),
            Shape::Rectangle(frame) => {
                stroke.line_join = LineJoin::Miter;
                let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
                let [first, others @ ..] = corners.map(|corner| places.at(frame.at(corner)));
                path.move_to(first.0, first.1);
                others.iter().for_each(|(x, y)| path.line_to(*x, *y));
                path.close();
            }
            Shape::Ellipse(frame) => {
                // How far the points that pull a curve are out, for a quarter of a circle.
                const PULL: f32 = 0.552_284_8;
                let at = |x: f32, y: f32| places.at(frame.at((x, y)));
                let start = at(1.0, 0.0);
                path.move_to(start.0, start.1);
                for (x, y) in [(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)] {
                    let (end_x, end_y): (f32, f32) = (-y, x);
                    let one = at(x + end_x * PULL, y + end_y * PULL);
                    let other = at(end_x + x * PULL, end_y + y * PULL);
                    let end = at(end_x, end_y);
                    path.cubic_to(one.0, one.1, other.0, other.1, end.0, end.1);
                }
                path.close();
            }
            Shape::Text(_) => return Vec::new(),
        }
        let path = path.finish().and_then(|path| path.stroke(&stroke, 1.0));
        path.into_iter().collect()
    }
}

fn dot((x, y): Place, width: f32) -> Vec<Path> {
    let dot = PathBuilder::from_circle(x, y, width / 2.0);
    dot.into_iter().collect()
}

fn arrow(from: Place, to: Place, width: f32) -> Vec<Path> {
    let (x, y) = (to.0 - from.0, to.1 - from.1);
    let length = x.hypot(y);
    if length < 0.01 {
        return dot(to, width);
    }
    let (x, y) = (x / length, y / length);
    // A short one is all head.
    let share = (length / (HEAD.0 * width)).min(1.0);
    let (back, side) = (HEAD.0 * width * share, HEAD.1 * width * share);
    let neck = (to.0 - x * back, to.1 - y * back);
    let mut head = PathBuilder::new();
    head.move_to(to.0, to.1);
    head.line_to(neck.0 - y * side, neck.1 + x * side);
    head.line_to(neck.0 + y * side, neck.1 - x * side);
    head.close();
    let mut shaft = PathBuilder::new();
    shaft.move_to(from.0, from.1);
    // Into the head, so that nothing shows between them.
    shaft.line_to(neck.0 + x * back * 0.3, neck.1 + y * back * 0.3);
    let stroke = Stroke {
        width: width * share,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    let shaft = shaft.finish().and_then(|path| path.stroke(&stroke, 1.0));
    [shaft, head.finish()].into_iter().flatten().collect()
}

/// Fills all of these with one color. Where they overlap it is that color, too.
fn fill(picture: &mut RgbaImage, paths: &[Path], color: Rgb) {
    let side = |least: f32, most: f32, whole: u32| {
        // What is below zero becomes zero.
        let from = (least.floor() as u32).min(whole);
        from..(most.ceil() as u32).min(whole)
    };
    let limits = paths.iter().map(Path::bounds);
    let limits = limits.reduce(|all, one| {
        let (left, top) = (all.left().min(one.left()), all.top().min(one.top()));
        let (right, bottom) = (all.right().max(one.right()), all.bottom().max(one.bottom()));
        Rect::from_ltrb(left, top, right, bottom).unwrap_or(all)
    });
    let sides = |limits: &Rect| [limits.left(), limits.top(), limits.right(), limits.bottom()];
    let is_near = |limits: &Rect| sides(limits).iter().all(|side| side.abs() < FARTHEST);
    let Some(limits) = limits.filter(is_near) else {
        return;
    };
    let columns = side(limits.left(), limits.right(), picture.width());
    let rows = side(limits.top(), limits.bottom(), picture.height());
    // `None` if there is nothing of it in the picture.
    let mask = Mask::new(
        columns.end.saturating_sub(columns.start),
        rows.end.saturating_sub(rows.start),
    );
    let Some(mut mask) = mask else {
        return;
    };
    let place = Transform::from_translate(-(columns.start as f32), -(rows.start as f32));
    for path in paths {
        mask.fill_path(path, FillRule::Winding, true, place);
    }
    let lines = mask.data().chunks_exact(mask.width() as usize);
    for (y, line) in rows.zip(lines) {
        for (x, covered) in columns.clone().zip(line) {
            if *covered > 0 {
                let pixel = &mut picture.get_pixel_mut(x, y).0;
                put(pixel, [color.r, color.g, color.b], *covered);
            }
        }
    }
}

/// Puts so much of a color over a pixel.
fn put(pixel: &mut [u8; 4], color: [u8; 3], alpha: u8) {
    let (alpha, below) = (u32::from(alpha), u32::from(pixel[3]));
    // Of 255 * 255.
    let rest = below * (255 - alpha);
    let all = alpha * 255 + rest;
    if all == 0 {
        return;
    }
    for (own, new) in pixel.iter_mut().zip(color) {
        *own = ((u32::from(new) * alpha * 255 + u32::from(*own) * rest + all / 2) / all) as u8;
    }
    pixel[3] = ((all + 127) / 255) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Turn;
    use crate::edit::{Geometry, Part, PictureEdit, halved, render};
    use crate::levels::Area;
    use image::Rgba;

    const SIZE: (u32, u32) = (400, 300);
    const RED: Rgb = Rgb::new(255, 0, 0);

    fn line(from: Place, to: Place) -> Mark {
        Mark {
            shape: Shape::Line(from, to),
            color: RED,
            width: 6.0,
        }
    }

    fn drawn(geometry: Geometry, marks: Vec<Mark>, part: Part) -> RgbaImage {
        let white = RgbaImage::from_pixel(SIZE.0, SIZE.1, Rgba([255; 4]));
        let edit = PictureEdit {
            geometry,
            marks,
            ..PictureEdit::default()
        };
        render(&white, SIZE, &edit, part)
    }

    /// The middle of what is red.
    fn middle(picture: &RgbaImage) -> (f32, f32) {
        let red = |pixel: &Rgba<u8>| pixel[0] > 200 && pixel[1] < 60;
        let all = picture.enumerate_pixels().filter(|(.., pixel)| red(pixel));
        let (mut sum, mut count) = ((0.0, 0.0), 0.0);
        for (x, y, _) in all {
            sum = (sum.0 + x as f32 + 0.5, sum.1 + y as f32 + 0.5);
            count += 1.0;
        }
        assert!(count > 0.0, "nothing is red");
        (sum.0 / count, sum.1 / count)
    }

    fn changed() -> Vec<Geometry> {
        let mut turned = Geometry::default();
        turned.turn(Turn::quarters(1), SIZE);
        let mut flipped = turned;
        flipped.flip(SIZE);
        let mut cut = flipped;
        cut.set_straighten(12.0, SIZE);
        cut.set_crop(
            Some(Area {
                x: 60,
                y: 60,
                width: 200,
                height: 250,
            }),
            SIZE,
        );
        let mut resized = cut;
        let size = resized.size(SIZE);
        resized.set_size((size.0 * 2, size.1 * 2), SIZE);
        let mut upside = Geometry::default();
        upside.turn(Turn::quarters(2), SIZE);
        vec![Geometry::default(), turned, flipped, cut, resized, upside]
    }

    #[test]
    fn a_mark_stays_on_its_pixel() {
        // One dot in the picture itself, and the mark on it.
        let at = (150.0, 130.0);
        for geometry in changed() {
            for part in [Part::Result, Part::Frame] {
                let mut picture = RgbaImage::from_pixel(SIZE.0, SIZE.1, Rgba([255; 4]));
                for (x, y) in (147..153).flat_map(|x| (127..133).map(move |y| (x, y))) {
                    picture.put_pixel(x, y, Rgba([255, 0, 0, 255]));
                }
                let edit = PictureEdit {
                    geometry,
                    ..PictureEdit::default()
                };
                let own = middle(&render(&picture, SIZE, &edit, part));
                let mark = middle(&drawn(geometry, vec![line(at, at)], part));
                let far = (own.0 - mark.0).hypot(own.1 - mark.1);
                assert!(far < 0.8, "{geometry:?} {part:?}: {own:?} {mark:?}");
                let places = geometry.places(SIZE, part == Part::Frame);
                let (there, back) = (places.at(at), places.back().at(places.at(at)));
                assert!((there.0 - own.0).hypot(there.1 - own.1) < 0.8);
                assert!((back.0 - at.0).hypot(back.1 - at.1) < 0.01);
            }
        }
    }

    #[test]
    fn a_smaller_copy_shows_the_same() {
        let frame = Frame {
            center: (200.0, 140.0),
            size: (160.0, 90.0),
            tilt: 0.0,
        };
        let shapes = [
            Shape::Line((20.0, 20.0), (300.0, 90.0)),
            Shape::Arrow((300.0, 250.0), (40.0, 60.0)),
            Shape::Pen(vec![
                (20.0, 20.0),
                (60.0, 90.0),
                (200.0, 30.0),
                (90.0, 250.0),
            ]),
            Shape::Rectangle(frame),
            Shape::Ellipse(Frame {
                tilt: 20.0,
                ..frame
            }),
        ];
        looks_the_same_when_smaller(&shapes);
    }

    #[test]
    #[ignore = "needs a font on the system"]
    fn a_smaller_copy_shows_the_same_text() {
        let words = Words {
            center: (200.0, 200.0),
            text: "Hello".into(),
            height: 60.0,
            bold: true,
        };
        looks_the_same_when_smaller(&[Shape::Text(words)]);
    }

    fn looks_the_same_when_smaller(shapes: &[Shape]) {
        let large = (1600, 1200);
        let white = RgbaImage::from_pixel(large.0, large.1, Rgba([255; 4]));
        let small = halved(&white).unwrap();
        for shape in shapes {
            let edit = PictureEdit {
                marks: vec![Mark {
                    shape: shape.clone(),
                    color: RED,
                    width: 8.0,
                }],
                ..PictureEdit::default()
            };
            let whole = render(&white, large, &edit, Part::Result);
            let copy = render(&small, large, &edit, Part::Result);
            let whole = halved(&whole).unwrap();
            let far = whole.pixels().zip(copy.pixels());
            let far = far.filter(|(a, b)| a[1].abs_diff(b[1]) > 110).count();
            let ink = |all: &RgbaImage| all.pixels().map(|it| 255 - usize::from(it[1])).sum();
            let (own, red): (usize, usize) = (ink(&whole), ink(&copy));
            assert!(
                red > 0 && own.abs_diff(red) * 20 < red,
                "{shape:?}: {own} {red}"
            );
            let (one, other) = (middle(&whole), middle(&copy));
            let way = (one.0 - other.0).hypot(one.1 - other.1);
            assert!(way < 1.0, "{shape:?}: {one:?} {other:?}");
            // Letters begin at a whole pixel. Of the others only an edge falls on another part of one.
            let is_text = matches!(shape, Shape::Text(_));
            assert!(is_text || far * 20 < red / 255, "{shape:?}: {far}");
        }
    }

    #[test]
    #[ignore = "needs a font on the system"]
    fn text_is_level_and_never_mirrored() {
        let words = |center| Mark {
            shape: Shape::Text(Words {
                center,
                text: "L".into(),
                height: 80.0,
                bold: true,
            }),
            color: RED,
            width: 0.0,
        };
        let part = |picture: &RgbaImage| {
            let red = |pixel: &Rgba<u8>| pixel[1] < 128;
            let all = picture.enumerate_pixels().filter(|(.., pixel)| red(pixel));
            let all: Vec<(u32, u32)> = all.map(|(x, y, _)| (x, y)).collect();
            let left = all.iter().map(|(x, _)| *x).min().unwrap();
            let top = all.iter().map(|(_, y)| *y).min().unwrap();
            let mut all: Vec<_> = all.iter().map(|(x, y)| (x - left, y - top)).collect();
            all.sort_unstable();
            all
        };
        let expected = part(&drawn(
            Geometry::default(),
            vec![words((200.0, 150.0))],
            Part::Result,
        ));
        for quarters in 0..4 {
            for is_flipped in [false, true] {
                let mut geometry = Geometry::default();
                geometry.turn(Turn::quarters(quarters), SIZE);
                if is_flipped {
                    geometry.flip(SIZE);
                }
                let own = part(&drawn(geometry, vec![words((200.0, 150.0))], Part::Result));
                assert!(own == expected, "{quarters} {is_flipped}");
            }
        }
    }

    #[test]
    fn what_can_be_seen_through_stays_so_around_a_mark() {
        let mut clear = RgbaImage::from_pixel(40, 40, Rgba([0, 90, 0, 100]));
        let edit = PictureEdit {
            marks: vec![line((10.0, 20.0), (30.0, 20.0))],
            ..PictureEdit::default()
        };
        clear.put_pixel(0, 0, Rgba([1, 2, 3, 0]));
        let new = render(&clear, (40, 40), &edit, Part::Result);
        assert_eq!(new.get_pixel(20, 20).0, [255, 0, 0, 255]);
        assert_eq!(new.get_pixel(5, 35).0, [0, 90, 0, 100]);
        assert_eq!(new.get_pixel(0, 0).0, [1, 2, 3, 0]);
        let mut pixel = [0, 0, 0, 0];
        put(&mut pixel, [200, 100, 50], 128);
        assert_eq!(pixel, [200, 100, 50, 128]);
    }

    #[test]
    fn a_mark_is_found_where_it_is() {
        let mut mark = line((10.0, 10.0), (110.0, 10.0));
        assert!(mark.is_at((60.0, 14.0), 2.0, None));
        assert!(!mark.is_at((60.0, 16.0), 2.0, None) && !mark.is_at((120.0, 10.0), 2.0, None));
        mark.move_by((0.0, 50.0));
        assert!(mark.is_at((60.0, 60.0), 0.0, None) && !mark.is_at((60.0, 10.0), 0.0, None));
        let frame = Frame {
            center: (100.0, 100.0),
            size: (80.0, 40.0),
            tilt: 90.0,
        };
        for shape in [Shape::Rectangle(frame), Shape::Ellipse(frame)] {
            let mark = Mark {
                shape,
                ..mark.clone()
            };
            // It stands upright.
            assert!(mark.is_at((100.0, 61.0), 1.0, None) && mark.is_at((81.0, 100.0), 1.0, None));
            assert!(!mark.is_at((100.0, 100.0), 1.0, None), "it is empty");
            assert!(!mark.is_at((138.0, 100.0), 1.0, None));
        }
        let round = Mark {
            shape: Shape::Ellipse(frame),
            ..mark.clone()
        };
        assert!(!round.is_at((81.0, 61.0), 1.0, None), "it has no corners");
    }

    #[test]
    fn wild_numbers_do_no_harm() {
        let wild = [f32::NAN, f32::INFINITY, -1e30, 1e30, 0.0];
        for number in wild {
            let frame = Frame {
                center: (number, 5.0),
                size: (number, number),
                tilt: number,
            };
            let words = Words {
                center: (number, number),
                text: "a".into(),
                height: number,
                bold: false,
            };
            for shape in [
                Shape::Pen(vec![]),
                Shape::Pen(vec![(number, 1.0)]),
                Shape::Pen(vec![(number, 1.0), (3.0, number), (5.0, 5.0)]),
                Shape::Line((1.0, 1.0), (number, 2.0)),
                Shape::Arrow((number, 1.0), (2.0, 2.0)),
                Shape::Rectangle(frame),
                Shape::Ellipse(frame),
                Shape::Text(words),
            ] {
                let mark = Mark {
                    shape,
                    color: RED,
                    width: number,
                };
                mark.is_at((1.0, 1.0), 2.0, None);
                let new = drawn(Geometry::default(), vec![mark], Part::Result);
                assert_eq!(new.dimensions(), SIZE);
            }
        }
    }

    #[test]
    fn it_is_read_as_it_was_written() {
        let mark = line((1.5, 2.0), (3.0, 4.0));
        let text = deck_core::serde_json::to_string(&mark).unwrap();
        assert_eq!(
            deck_core::serde_json::from_str::<Mark>(&text).unwrap(),
            mark
        );
        let old: PictureEdit = deck_core::serde_json::from_str("{}").unwrap();
        assert!(old.is_empty());
        let edit = PictureEdit {
            marks: vec![mark],
            ..PictureEdit::default()
        };
        assert!(!edit.is_empty());
    }
}
