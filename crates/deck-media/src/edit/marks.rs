//! Marks on pictures. What they are and how they are drawn is in [`deck_recorder::drawing`], as films have them, too.

pub use deck_recorder::drawing::{Affine, Fill, Frame, LEAST_LETTERS, Mark, Place, Shape, Words};

#[cfg(test)]
mod tests {
    use crate::Turn;
    use crate::edit::{Frame, Mark, Place, Shape, Words};
    use crate::edit::{Geometry, Part, PictureEdit, halved, render};
    use crate::levels::Area;
    use deck_core::color::Rgb;
    use image::Rgba;
    use image::RgbaImage;

    const SIZE: (u32, u32) = (400, 300);
    const RED: Rgb = Rgb::new(255, 0, 0);

    fn line(from: Place, to: Place) -> Mark {
        Mark {
            shape: Shape::Line(from, to),
            color: RED,
            width: 6.0,
            fill: None,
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
                    fill: None,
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
            fill: None,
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
                    fill: None,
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
