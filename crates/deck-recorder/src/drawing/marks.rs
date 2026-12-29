//! What is drawn on a picture: arrows, lines, shapes and text.
//!
//! Places and sizes are in pixels of the upright original. The marks are drawn when the picture has its new size, so
//! they are sharp, and text is level and never mirrored, however the picture was turned.

use super::{Affine, Place};
use crate::builtin::{draw_letters, letters_room};
use crate::scene::TextSource;
use deck_core::color::Rgb;
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, Path, PathBuilder, Rect, Stroke, Transform};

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
    /// What is within a rectangle or an ellipse, below its line. `None` for nothing: what is there is seen as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
}

/// A color within a shape. It lies on the picture, and what is below can be seen through it if it is not opaque. It is
/// for looks: to hide something, there are covers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    /// The color.
    pub color: Rgb,
    /// How much of it there is, from 0 for nothing to 1 for a color that nothing is seen through.
    pub opacity: f32,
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

    /// Whether the place is in the ellipse.
    fn is_round_in(&self, at: Place) -> bool {
        let (x, y) = self.seen(at);
        (2.0 * x / self.size.0).hypot(2.0 * y / self.size.1) <= 1.0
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

impl Fill {
    /// How much of it there is, of 255.
    fn alpha(self) -> u8 {
        // What is no number becomes zero.
        (self.opacity.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

impl Shape {
    /// Whether there is something within it that can have a color.
    pub const fn has_inside(&self) -> bool {
        matches!(self, Self::Rectangle(_) | Self::Ellipse(_))
    }
}

impl Mark {
    /// What is within it and can be seen.
    fn shown_fill(&self) -> Option<(Rgb, u8)> {
        let fill = self.fill.filter(|_| self.shape.has_inside())?;
        (fill.alpha() > 0).then_some((fill.color, fill.alpha()))
    }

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

    /// Whether there is something of it at this place, or this near to it. What is within a shape is only if it is filled.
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
            Shape::Rectangle(frame) => match self.shown_fill() {
                Some(_) => frame.has(at, reach),
                None => frame.has_side(at, reach),
            },
            Shape::Ellipse(frame) => {
                frame.has_round(at, reach) || self.shown_fill().is_some() && frame.is_round_in(at)
            }
            Shape::Text(_) => text.is_some_and(|frame| frame.has(at, 0.0)),
        }
    }

    /// Draws it. `places` says where the places of the original are in `picture`.
    pub fn draw(&self, picture: &mut RgbaImage, places: &Affine) {
        if let Shape::Text(words) = &self.shape {
            return self.write(words, picture, places);
        }
        let width = (self.width * places.scale()).clamp(0.1, 10_000.0);
        if let Some((color, alpha)) = self.shown_fill()
            && let Some(inside) = self.outline(places)
        {
            paint(picture, &[inside], color, alpha);
        }
        let paths = self.paths(places, width);
        paint(picture, &paths, self.color, 255);
    }

    /// Only this, on a picture that is as large as needed, and where the corner of that is on one of this `size`.
    /// `None` if nothing of it is there.
    pub(crate) fn drawn_alone(
        &self,
        places: &Affine,
        size: (u32, u32),
    ) -> Option<(RgbaImage, (u32, u32))> {
        let [left, top, right, bottom] = self.limits(places)?;
        let side = |least: f32, most: f32, whole: u32| {
            // With what is mixed at the edges. What is below zero becomes zero.
            let from = ((least - 1.0).floor() as u32).min(whole);
            let to = ((most + 1.0).ceil() as u32).min(whole);
            (to > from).then_some((from, to - from))
        };
        let (x, width) = side(left, right, size.0)?;
        let (y, height) = side(top, bottom, size.1)?;
        let mut picture = RgbaImage::new(width, height);
        let own = places.then((1.0, 1.0), (-(x as f32), -(y as f32)));
        self.draw(&mut picture, &own);
        Some((picture, (x, y)))
    }

    /// What it is between: left, top, right and bottom.
    fn limits(&self, places: &Affine) -> Option<[f32; 4]> {
        if let Shape::Text(words) = &self.shape {
            let size = (words.height * places.scale()).clamp(1.0, MOST_LETTERS);
            let (width, height) = letters_room(&words.source(self.color), size)?;
            let (x, y) = places.at(words.center);
            // Some letters are a little outside.
            let (width, height) = (width / 2.0 + size, height / 2.0 + size);
            return Some([x - width, y - height, x + width, y + height]);
        }
        let width = (self.width * places.scale()).clamp(0.1, 10_000.0);
        let mut paths = self.paths(places, width);
        paths.extend(self.outline(places));
        let of = |path: &Path| {
            let bounds = path.bounds();
            [bounds.left(), bounds.top(), bounds.right(), bounds.bottom()]
        };
        paths.iter().map(of).reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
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

    /// The closed line around a rectangle or an ellipse, in pixels of the new picture.
    fn outline(&self, places: &Affine) -> Option<Path> {
        let mut path = PathBuilder::new();
        match &self.shape {
            Shape::Rectangle(frame) => {
                let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
                let [first, others @ ..] = corners.map(|corner| places.at(frame.at(corner)));
                path.move_to(first.0, first.1);
                others.iter().for_each(|(x, y)| path.line_to(*x, *y));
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
            }
            _ => return None,
        }
        path.close();
        path.finish()
    }

    /// What its lines cover, in pixels of the new picture. `width` is that of the lines there.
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
            Shape::Rectangle(_) | Shape::Ellipse(_) => {
                if matches!(self.shape, Shape::Rectangle(_)) {
                    stroke.line_join = LineJoin::Miter;
                }
                let line = self.outline(places);
                return (line.and_then(|line| line.stroke(&stroke, 1.0)).into_iter()).collect();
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

/// Fills all of these with so much of one color. Where they overlap there is not more of it.
fn paint(picture: &mut RgbaImage, paths: &[Path], color: Rgb, alpha: u8) {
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
                let covered = (u16::from(*covered) * u16::from(alpha) + 127) / 255;
                // It is not more than either of them.
                put(pixel, [color.r, color.g, color.b], covered as u8);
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

    #[test]
    fn colors_mix_with_what_can_be_seen_through() {
        let mut pixel = [0, 0, 0, 0];
        put(&mut pixel, [200, 100, 50], 128);
        assert_eq!(pixel, [200, 100, 50, 128]);
        let mut pixel = [0, 0, 0, 255];
        put(&mut pixel, [200, 100, 50], 128);
        assert_eq!(pixel, [100, 50, 25, 255]);
    }

    fn filled(shape: Shape, opacity: f32) -> Mark {
        Mark {
            shape,
            color: Rgb::new(255, 0, 0),
            width: 4.0,
            fill: Some(Fill {
                color: Rgb::new(0, 0, 255),
                opacity,
            }),
        }
    }

    #[test]
    fn a_fill_is_below_the_line_and_only_within() {
        let frame = Frame {
            center: (50.0, 40.0),
            size: (60.0, 40.0),
            tilt: 0.0,
        };
        for shape in [Shape::Rectangle(frame), Shape::Ellipse(frame)] {
            let drawn = |mark: &Mark| {
                let mut picture = RgbaImage::from_pixel(100, 80, image::Rgba([255; 4]));
                mark.draw(&mut picture, &Affine::NONE);
                picture
            };
            let half = filled(shape.clone(), 0.5);
            let picture = drawn(&half);
            assert_eq!(picture.get_pixel(50, 40).0, [127, 127, 255, 255]);
            // The left side is opaque, although half of its width is over the fill.
            for x in [19, 20] {
                assert!(picture.get_pixel(x, 40).0[1] < 40, "{shape:?}");
            }
            assert_eq!(picture.get_pixel(10, 40).0, [255; 4]);
            assert_eq!(
                drawn(&filled(shape.clone(), 1.0)).get_pixel(50, 40).0,
                [0, 0, 255, 255]
            );
            // Something without a fill, and one that is not seen, look the same.
            let empty = Mark {
                fill: None,
                ..half.clone()
            };
            for none in [0.0, -1.0, f32::NAN] {
                let none = filled(shape.clone(), none);
                assert!(drawn(&none) == drawn(&empty));
                assert!(!none.is_at((50.0, 40.0), 1.0, None));
            }
            // It can be taken hold of by what is in it.
            assert!(half.is_at((50.0, 40.0), 1.0, None) && !half.is_at((5.0, 40.0), 1.0, None));
        }
        let line = filled(Shape::Line((10.0, 40.0), (90.0, 40.0)), 1.0);
        let mut picture = RgbaImage::new(100, 80);
        line.draw(&mut picture, &Affine::NONE);
        assert!(
            picture.pixels().all(|pixel| pixel.0[2] == 0),
            "it has no inside"
        );
    }
}
