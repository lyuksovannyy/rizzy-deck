//! Covering a part of a picture, so that what was there is gone.

use crate::levels::Area;
use deck_core::color::Rgb;
use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

/// A part of a picture that is one color.
///
/// The pixels of the original are replaced before anything else is made of them, and not painted over at the end: made
/// smaller or turned, a pixel at the edge would have something of what is below in it. Pixelating and blurring are no
/// covers, as text can be read through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cover {
    /// Where it is, in pixels of the upright original.
    pub area: Area,
    /// What is there instead.
    pub color: Rgb,
}

impl Cover {
    /// Replaces the pixels. `picture` is the original, which is `size` large, or a smaller copy of it.
    pub(super) fn apply(&self, picture: &mut RgbaImage, size: (u32, u32)) {
        let span = |start: u32, length: u32, whole: u32, own: u32| {
            let scale = f64::from(own) / f64::from(whole);
            let end = f64::from(start.saturating_add(length).min(whole)) * scale;
            // One pixel more on every side: an edge between two pixels has something of both.
            let start = ((f64::from(start) * scale).floor() as u32).saturating_sub(1);
            start..(end.ceil() as u32).saturating_add(1).min(own)
        };
        let columns = span(self.area.x, self.area.width, size.0, picture.width());
        let rows = span(self.area.y, self.area.height, size.1, picture.height());
        let color = Rgba([self.color.r, self.color.g, self.color.b, 255]);
        for y in rows {
            for x in columns.clone() {
                picture.put_pixel(x, y, color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Turn;
    use crate::edit::{Look, Part, PictureEdit, halved, render};
    use crate::write::{Format, Keep, Notes, Output, encode};

    const SIZE: (u32, u32) = (640, 480);
    const AREA: Area = Area {
        x: 201,
        y: 103,
        width: 97,
        height: 33,
    };

    /// The same around the area, and something else in it.
    fn with_secret(secret: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
        RgbaImage::from_fn(SIZE.0, SIZE.1, |x, y| {
            let is_in = |at: u32, start: u32, length: u32| (start..start + length).contains(&at);
            match is_in(x, AREA.x, AREA.width) && is_in(y, AREA.y, AREA.height) {
                true => Rgba(secret(x, y)),
                false => Rgba([(x / 3) as u8, (y / 2) as u8, 90, 255]),
            }
        })
    }

    fn covered() -> PictureEdit {
        PictureEdit {
            covers: vec![Cover {
                area: AREA,
                color: Rgb::new(20, 30, 40),
            }],
            ..PictureEdit::default()
        }
    }

    #[test]
    fn nothing_of_what_is_below_is_in_the_file() {
        let one = with_secret(|x, y| [(x * 7) as u8, (y * 13) as u8, 255, 255]);
        let other = with_secret(|x, _| [0, 255, 0, (x % 2 * 255) as u8]);
        let mut edits = vec![covered()];
        let mut look = covered();
        look.look = Look {
            brightness: 0.2,
            contrast: 0.3,
            saturation: -0.5,
        };
        edits.push(look);
        let mut smaller = covered();
        smaller.geometry.set_size((211, 167), SIZE);
        edits.push(smaller);
        let mut turned = covered();
        turned.geometry.turn(Turn::quarters(1), SIZE);
        turned.geometry.flip(SIZE);
        turned.geometry.set_straighten(7.0, SIZE);
        edits.push(turned.clone());
        turned.geometry.set_size((900, 1300), SIZE);
        edits.push(turned);
        for edit in edits {
            for part in [Part::Result, Part::Frame] {
                let new = render(&one, SIZE, &edit, part);
                assert!(new == render(&other, SIZE, &edit, part), "{edit:?}");
                for format in Format::ALL {
                    let file = |picture: &RgbaImage| {
                        let output = Output {
                            format,
                            quality: 92,
                            keep: Keep::All,
                        };
                        encode(
                            render(picture, SIZE, &edit, part),
                            &Notes::default(),
                            output,
                        )
                    };
                    assert!(file(&one).unwrap() == file(&other).unwrap(), "{format:?}");
                }
            }
        }
    }

    #[test]
    fn it_is_solid_and_a_little_larger() {
        let picture = with_secret(|_, _| [255; 4]);
        let mut edit = covered();
        // It is the color that was chosen, whatever the light.
        edit.look.brightness = 0.5;
        let new = render(&picture, SIZE, &edit, Part::Result);
        for (x, y) in [(200, 102), (298, 136), (250, 120)] {
            assert_eq!(new.get_pixel(x, y).0, [20, 30, 40, 255], "{x} {y}");
        }
        assert_ne!(new.get_pixel(199, 120).0, [20, 30, 40, 255]);
        assert_ne!(new.get_pixel(299, 120).0, [20, 30, 40, 255]);
        // The same in a smaller copy, for looking at it.
        let small = halved(&picture).unwrap();
        let new = render(&small, SIZE, &edit, Part::Result);
        for (x, y) in [(99, 50), (149, 68), (120, 60)] {
            assert_eq!(new.get_pixel(x, y).0, [20, 30, 40, 255], "{x} {y}");
        }
    }

    #[test]
    fn wild_numbers_do_no_harm() {
        let mut edit = covered();
        for (x, y, width, height) in [
            (u32::MAX, 0, 5, 5),
            (0, 0, u32::MAX, u32::MAX),
            (639, 479, 0, 0),
            (5, 700, 3, u32::MAX),
        ] {
            edit.covers[0].area = Area {
                x,
                y,
                width,
                height,
            };
            let picture = RgbaImage::new(SIZE.0, SIZE.1);
            assert_eq!(
                render(&picture, SIZE, &edit, Part::Result).dimensions(),
                SIZE
            );
        }
    }
}
