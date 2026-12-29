//! The pixels of a picture in several sizes, cut into pieces.
//!
//! A graphics card samples a picture between its pixels, but only next to where it looks. A picture that is drawn at
//! less than half its size gets rough that way. So there are copies, each half as large as the one before, and the
//! [smallest one that is still large enough](Levels::level_for) is drawn.
//!
//! Cards also have a largest size for a picture, and what is not visible should not be sent there. So every copy is
//! cut into pieces of at most [`PIECE`] pixels. Two pieces beside each other share one row of pixels, and each is
//! [drawn](Area::drawn) up to the middle of it: there both have the same color, so that nothing shows between them.

use image::RgbaImage;
use serde::{Deserialize, Serialize};

/// The longest side of a piece.
pub const PIECE: u32 = 2048;

/// No smaller copies are made of one whose sides are at most this long.
const SMALLEST: u32 = 128;

/// How far a picture is turned, clockwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub struct Turn(u8);

impl From<u8> for Turn {
    fn from(quarters: u8) -> Self {
        Self(quarters % 4)
    }
}

impl From<Turn> for u8 {
    fn from(Turn(quarters): Turn) -> Self {
        quarters
    }
}

impl Turn {
    /// Not at all.
    pub const NONE: Self = Self(0);

    /// So many quarters, against the clock if negative.
    pub fn quarters(quarters: i32) -> Self {
        Self(quarters.rem_euclid(4) as u8)
    }

    /// What takes it back.
    pub fn back(self) -> Self {
        self.until(Self::NONE)
    }

    /// Both after each other.
    pub fn then(self, next: Self) -> Self {
        Self((self.0 + next.0) % 4)
    }

    /// What leads from `self` to `to`.
    pub fn until(self, to: Self) -> Self {
        Self((4 + to.0 - self.0) % 4)
    }

    /// The size of something of this size afterwards.
    pub fn size<T>(self, (width, height): (T, T)) -> (T, T) {
        match self.0 % 2 {
            0 => (width, height),
            _ => (height, width),
        }
    }
}

/// A part of a picture, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    /// The first column.
    pub x: u32,
    /// The first row.
    pub y: u32,
    /// How many columns.
    pub width: u32,
    /// How many rows.
    pub height: u32,
}

impl Area {
    /// The part of the picture that a piece is drawn on: left, top, right and bottom, in pixels of a picture of this
    /// size. Pieces cover the picture without gaps and do not overlap.
    pub fn drawn(&self, (width, height): (u32, u32)) -> [f32; 4] {
        let side = |from: u32, length: u32, whole: u32| {
            let to = from + length;
            let start = if from == 0 { 0.0 } else { from as f32 + 0.5 };
            let end = if to == whole {
                to as f32
            } else {
                to as f32 - 0.5
            };
            (start, end)
        };
        let (left, right) = side(self.x, self.width, width);
        let (top, bottom) = side(self.y, self.height, height);
        [left, top, right, bottom]
    }

    /// The same part once a picture of this size is turned.
    pub fn turned(self, turn: Turn, (width, height): (u32, u32)) -> Self {
        let Self { x, y, .. } = self;
        let (right, bottom) = (width - x - self.width, height - y - self.height);
        let (x, y) = match turn.0 {
            0 => (x, y),
            1 => (bottom, x),
            2 => (right, bottom),
            _ => (y, right),
        };
        let (width, height) = turn.size((self.width, self.height));
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// One of the pieces. `P` is what holds its pixels: at first their bytes, blue, green, red and alpha, where the alpha
/// is not multiplied into the others.
#[derive(Debug, Clone)]
pub struct Piece<P = Vec<u8>> {
    /// Where it is.
    pub area: Area,
    /// What is there.
    pub pixels: P,
}

/// The picture in one size.
#[derive(Debug, Clone)]
pub struct Level<P = Vec<u8>> {
    /// In pixels.
    pub size: (u32, u32),
    /// In no particular order.
    pub pieces: Vec<Piece<P>>,
}

/// A picture in all its sizes.
#[derive(Debug, Clone)]
pub struct Levels<P = Vec<u8>> {
    /// The size at which it is shown at 100 %.
    pub size: (u32, u32),
    /// Whether something can be seen through it.
    pub is_transparent: bool,
    /// The largest one first. There is at least one.
    pub levels: Vec<Level<P>>,
}

impl Levels {
    /// Cuts a picture.
    pub fn cut(picture: RgbaImage) -> Self {
        let size = picture.dimensions();
        let mut pixels = picture.into_raw();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self::cut_bgra(size, pixels)
    }

    /// The same for one whose bytes are in the order of [`Piece`] already. What there is too much or too little of
    /// `pixels` is left out or transparent.
    pub fn cut_bgra(size: (u32, u32), mut pixels: Vec<u8>) -> Self {
        let size = (size.0.max(1), size.1.max(1));
        pixels.resize(size.0 as usize * size.1 as usize * 4, 0);
        let is_transparent = pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] < 255);
        let mut levels = Vec::new();
        let mut now = size;
        loop {
            let half = (now.0.max(now.1) > SMALLEST).then(|| halve(now, &pixels, is_transparent));
            levels.push(Level {
                size: now,
                pieces: pieces(now, pixels),
            });
            match half {
                Some((half, smaller)) => (now, pixels) = (half, smaller),
                None => break,
            }
        }
        Self {
            size,
            is_transparent,
            levels,
        }
    }
}

impl<P> Levels<P> {
    /// How many bytes its pixels are.
    pub fn bytes(&self) -> usize {
        let pieces = self.levels.iter().flat_map(|level| &level.pieces);
        let bytes = |piece: &Piece<P>| piece.area.width as usize * piece.area.height as usize * 4;
        pieces.map(bytes).sum()
    }

    /// The copy to draw this wide, in pixels of the screen.
    pub fn level_for(&self, width: f32) -> &Level<P> {
        let is_enough = |level: &&Level<P>| level.size.0 as f32 >= width - 0.5;
        let found = self.levels.iter().rev().find(is_enough);
        found.unwrap_or(&self.levels[0])
    }

    /// Holds the pixels in another way.
    pub fn map<Q>(self, mut change: impl FnMut(Area, P) -> Q) -> Levels<Q> {
        let mut piece = |piece: Piece<P>| Piece {
            area: piece.area,
            pixels: change(piece.area, piece.pixels),
        };
        let level = |level: Level<P>| Level {
            size: level.size,
            pieces: level.pieces.into_iter().map(&mut piece).collect(),
        };
        Levels {
            size: self.size,
            is_transparent: self.is_transparent,
            levels: self.levels.into_iter().map(level).collect(),
        }
    }

    /// A turned copy, piece by piece. `bytes` gets at those of a piece.
    pub fn turned(&self, turn: Turn, bytes: impl Fn(&P) -> &[u8]) -> Levels {
        let level = |level: &Level<P>| Level {
            size: turn.size(level.size),
            pieces: (level.pieces.iter())
                .map(|piece| Piece {
                    area: piece.area.turned(turn, level.size),
                    pixels: turn_pixels(turn, piece.area, bytes(&piece.pixels)),
                })
                .collect(),
        };
        Levels {
            size: turn.size(self.size),
            is_transparent: self.is_transparent,
            levels: self.levels.iter().map(level).collect(),
        }
    }

    /// The picture in one part again, in its largest size.
    pub fn whole(&self, bytes: impl Fn(&P) -> &[u8]) -> RgbaImage {
        let level = &self.levels[0];
        let width = level.size.0 as usize;
        let mut whole = RgbaImage::new(level.size.0, level.size.1);
        let pixels = whole.as_chunks_mut::<4>().0;
        for Piece { area, pixels: from } in &level.pieces {
            let rows = bytes(from)
                .as_chunks::<4>()
                .0
                .chunks_exact(area.width as usize);
            for (row, from) in rows.enumerate() {
                let start = (area.y as usize + row) * width + area.x as usize;
                for (to, [b, g, r, a]) in pixels[start..].iter_mut().zip(from) {
                    *to = [*r, *g, *b, *a];
                }
            }
        }
        whole
    }
}

/// Where the pieces of a side start, and how long they are.
fn steps(length: u32) -> impl Iterator<Item = (u32, u32)> {
    let starts = (0..length.max(2) - 1).step_by(PIECE as usize - 1);
    starts.map(move |start| (start, PIECE.min(length - start)))
}

fn pieces(size: (u32, u32), pixels: Vec<u8>) -> Vec<Piece> {
    if size.0.max(size.1) <= PIECE {
        let area = Area {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        return vec![Piece { area, pixels }];
    }
    let row = size.0 as usize * 4;
    let mut pieces = Vec::new();
    for (y, height) in steps(size.1) {
        for (x, width) in steps(size.0) {
            let mut part = Vec::with_capacity(width as usize * height as usize * 4);
            let rows = pixels.chunks_exact(row).skip(y as usize);
            for from in rows.take(height as usize) {
                let start = x as usize * 4;
                part.extend_from_slice(&from[start..start + width as usize * 4]);
            }
            pieces.push(Piece {
                area: Area {
                    x,
                    y,
                    width,
                    height,
                },
                pixels: part,
            });
        }
    }
    pieces
}

/// Makes one pixel of four. The last ones of an odd side count twice.
fn halve(
    (width, height): (u32, u32),
    pixels: &[u8],
    is_transparent: bool,
) -> ((u32, u32), Vec<u8>) {
    let half = (width.div_ceil(2), height.div_ceil(2));
    let pixels = pixels.as_chunks::<4>().0;
    let width = width as usize;
    let mut smaller = Vec::with_capacity(half.0 as usize * half.1 as usize * 4);
    // Without a list of the rows, which would take more than the pixels of a picture that is one of them wide.
    for pair in pixels.chunks(width * 2) {
        let (upper, lower) = (&pair[..width], &pair[pair.len() - width..]);
        for (up, down) in upper.chunks(2).zip(lower.chunks(2)) {
            let four = [up[0], up[up.len() - 1], down[0], down[down.len() - 1]];
            let mix = match is_transparent {
                true => mix_transparent(four),
                false => mix(four),
            };
            smaller.extend_from_slice(&mix);
        }
    }
    (half, smaller)
}

fn mix(four: [[u8; 4]; 4]) -> [u8; 4] {
    let mut mixed = [0; 4];
    for (channel, mixed) in mixed.iter_mut().enumerate() {
        let sum: u16 = four.iter().map(|pixel| u16::from(pixel[channel])).sum();
        *mixed = ((sum + 2) / 4) as u8;
    }
    mixed
}

/// The color of what cannot be seen must not count.
fn mix_transparent(four: [[u8; 4]; 4]) -> [u8; 4] {
    let alpha: u32 = four.iter().map(|pixel| u32::from(pixel[3])).sum();
    if alpha == 0 {
        return [0; 4];
    }
    let mut mixed = [0; 4];
    for (channel, mixed) in mixed.iter_mut().enumerate().take(3) {
        let seen = |pixel: &[u8; 4]| u32::from(pixel[channel]) * u32::from(pixel[3]);
        *mixed = ((four.iter().map(seen).sum::<u32>() + alpha / 2) / alpha) as u8;
    }
    mixed[3] = ((alpha + 2) / 4) as u8;
    mixed
}

fn turn_pixels(turn: Turn, area: Area, pixels: &[u8]) -> Vec<u8> {
    let from = pixels.as_chunks::<4>().0;
    let (width, height) = (area.width as usize, area.height as usize);
    let mut turned = Vec::with_capacity(pixels.len());
    match turn.0 {
        0 => turned.extend_from_slice(pixels),
        2 => from
            .iter()
            .rev()
            .for_each(|pixel| turned.extend_from_slice(pixel)),
        quarter => {
            for column in 0..width {
                for row in 0..height {
                    let at = match quarter {
                        1 => (height - 1 - row) * width + column,
                        _ => row * width + (width - 1 - column),
                    };
                    turned.extend_from_slice(&from[at]);
                }
            }
        }
    }
    turned
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// Every pixel has a color of its own.
    fn picture(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            Rgba([
                x as u8,
                y as u8,
                (x >> 8) as u8 | ((y >> 8) as u8) << 4,
                255,
            ])
        })
    }

    fn bytes(pixels: &Vec<u8>) -> &[u8] {
        pixels
    }

    #[test]
    fn pieces_make_the_picture_again() {
        for size in [
            (1, 1),
            (5, 3),
            (2048, 2),
            (2049, 2),
            (4095, 3),
            (4096, 3),
            (3, 5000),
        ] {
            let whole = picture(size.0, size.1);
            let cut = Levels::cut(whole.clone());
            assert_eq!(cut.size, size);
            assert!(cut.whole(bytes) == whole, "{size:?}");
            for piece in cut.levels.iter().flat_map(|level| &level.pieces) {
                let Area { width, height, .. } = piece.area;
                assert!(width.max(height) <= PIECE);
                assert_eq!(piece.pixels.len(), (width * height * 4) as usize);
            }
        }
    }

    #[test]
    fn what_is_drawn_has_no_gaps_and_no_seams() {
        for turn in [0, 1] {
            let cut = Levels::cut(picture(6000, 2100)).turned(Turn::quarters(turn), bytes);
            for level in &cut.levels {
                let drawn: Vec<_> = (level.pieces.iter())
                    .map(|piece| piece.area.drawn(level.size))
                    .collect();
                let area = |[left, top, right, bottom]: [f32; 4]| {
                    f64::from(right - left) * f64::from(bottom - top)
                };
                let covered: f64 = drawn.iter().copied().map(area).sum();
                assert_eq!(covered, f64::from(level.size.0) * f64::from(level.size.1));
                for (index, a) in drawn.iter().enumerate() {
                    for b in &drawn[index + 1..] {
                        let apart = a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1];
                        assert!(apart, "{a:?} {b:?}");
                    }
                }
                // Both have the pixel in whose middle they meet.
                for (piece, drawn) in level.pieces.iter().zip(&drawn) {
                    let Area { x, y, .. } = piece.area;
                    let right = (x + piece.area.width) as f32;
                    let bottom = (y + piece.area.height) as f32;
                    assert!(drawn[0] == 0.0 || drawn[0] == x as f32 + 0.5);
                    assert!(drawn[1] == 0.0 || drawn[1] == y as f32 + 0.5);
                    assert!(drawn[2] == level.size.0 as f32 || drawn[2] == right - 0.5);
                    assert!(drawn[3] == level.size.1 as f32 || drawn[3] == bottom - 0.5);
                }
            }
        }
    }

    #[test]
    fn the_smallest_copy_that_is_large_enough_is_drawn() {
        let cut = Levels::cut(RgbaImage::new(1000, 10));
        let sizes: Vec<_> = cut.levels.iter().map(|level| level.size).collect();
        assert_eq!(sizes, [(1000, 10), (500, 5), (250, 3), (125, 2)]);
        let width = |drawn: f32| cut.level_for(drawn).size.0;
        assert_eq!(width(5000.0), 1000);
        assert_eq!(width(501.0), 1000);
        assert_eq!(width(500.0), 500);
        assert_eq!(width(251.0), 500);
        assert_eq!(width(3.0), 125);
    }

    #[test]
    fn a_picture_of_one_column_is_halved_like_any_other() {
        let gray = |y: u32| (y % 200) as u8;
        let column = RgbaImage::from_fn(1, 301, |_, y| Rgba([gray(y), 0, 0, 255]));
        let cut = Levels::cut(column);
        let sizes: Vec<_> = cut.levels.iter().map(|level| level.size).collect();
        assert_eq!(sizes, [(1, 301), (1, 151), (1, 76)]);
        let reds: Vec<u8> = (cut.levels[1].pieces[0].pixels.as_chunks::<4>().0.iter())
            .map(|pixel| pixel[2])
            .collect();
        // The sum of both is odd, and is rounded up. The last row counts twice.
        assert_eq!(reds[..3], [1, 3, 5]);
        assert_eq!(reds[150], gray(300));
    }

    #[test]
    fn half_the_size_has_the_colors_in_between() {
        let mut two = RgbaImage::new(130, 1);
        for (x, _, pixel) in two.enumerate_pixels_mut() {
            *pixel = Rgba([if x % 2 == 0 { 0 } else { 200 }, 10, 0, 255]);
        }
        let cut = Levels::cut(two.clone());
        assert!(!cut.is_transparent);
        assert_eq!(cut.levels[1].pieces[0].pixels[..4], [0, 10, 100, 255]);
        // Nobody sees the color of what is transparent.
        for (x, _, pixel) in two.enumerate_pixels_mut() {
            pixel[3] = if x % 2 == 0 { 0 } else { 255 };
        }
        let cut = Levels::cut(two);
        assert!(cut.is_transparent);
        assert_eq!(cut.levels[1].pieces[0].pixels[..4], [0, 10, 200, 128]);
    }

    #[test]
    fn turning_goes_clockwise() {
        for size in [(7, 4), (2500, 3), (3, 4500)] {
            let whole = picture(size.0, size.1);
            let cut = Levels::cut(whole.clone());
            let expected = [
                whole.clone(),
                image::imageops::rotate90(&whole),
                image::imageops::rotate180(&whole),
                image::imageops::rotate270(&whole),
            ];
            for (quarters, expected) in expected.iter().enumerate() {
                let turned = cut.turned(Turn::quarters(quarters as i32), bytes);
                assert_eq!(turned.size, expected.dimensions());
                assert!(turned.whole(bytes) == *expected, "{size:?} {quarters}");
            }
        }
    }

    #[test]
    fn turns_add_up() {
        let left = Turn::quarters(-1);
        assert_eq!(left, Turn::quarters(3));
        assert_eq!(left.then(Turn::quarters(1)), Turn::NONE);
        for from in 0..4 {
            for to in 0..4 {
                let (from, to) = (Turn::quarters(from), Turn::quarters(to));
                assert_eq!(from.then(from.until(to)), to);
            }
        }
        assert_eq!(left.size((3, 2)), (2, 3));
        assert_eq!(Turn::quarters(2).size((3, 2)), (3, 2));
    }

    #[test]
    fn missing_pixels_are_transparent() {
        let cut = Levels::cut_bgra((2, 2), vec![9; 5]);
        assert!(cut.is_transparent);
        assert_eq!(cut.bytes(), 16);
        assert_eq!(Levels::cut_bgra((0, 0), Vec::new()).size, (1, 1));
    }
}
