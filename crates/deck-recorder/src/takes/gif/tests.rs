use super::super::write::FileSettings;
use super::super::{ClipFormat, FfmpegMedia, FfmpegWriter, Media as _, save_file};
use super::*;
use crate::drawing::{Fill, Frame, Mark, Shape};
use crate::encoder::EncoderCatalog;
use crate::ffmpeg::Ffmpeg;
use crate::settings::RecorderSettings;
use crate::takes::{MarkLayer, TextLayer};
use deck_core::color::Rgb;
use std::path::PathBuf;
use std::sync::Arc;

const RED: Rgba<u8> = Rgba([200, 20, 30, 255]);
const BLUE: Rgba<u8> = Rgba([10, 30, 220, 255]);

/// A square of 6 pixels that goes from the left to the right over nothing, and a corner that stays.
fn walking(count: u32) -> Vec<RgbaImage> {
    let picture = |step: u32| {
        RgbaImage::from_fn(31, 17, |x, y| {
            let is_square = (3 * step..3 * step + 6).contains(&x) && (4..10).contains(&y);
            match (is_square, x < 3 && y < 2) {
                (true, _) => RED,
                (_, true) => BLUE,
                _ => CLEAR,
            }
        })
    };
    (0..count).map(picture).collect()
}

fn written(pictures: &[RgbaImage], times: &[u16], repeat: Option<Repeat>) -> Vec<u8> {
    let (width, height) = pictures[0].dimensions();
    let size = CanvasSize::new(width, height);
    let mut file = Vec::new();
    let mut new = NewGif::new(&mut file, size, repeat).unwrap();
    for (picture, time) in pictures.iter().zip(times) {
        new.push(picture.clone(), *time).unwrap();
    }
    assert_eq!(new.finish().unwrap(), pictures.len());
    file
}

/// The pictures as a reader that is not ours puts them together.
fn read(file: &Path) -> (Vec<RgbaImage>, Vec<u16>) {
    let mut pictures = Vec::new();
    let damage = each_picture(file, |mut picture, _| {
        for pixel in picture.pixels_mut().filter(|pixel| pixel.0[3] == 0) {
            *pixel = CLEAR;
        }
        pictures.push(picture);
        Ok(true)
    });
    assert_eq!(damage.unwrap(), None);
    (pictures, Times::read(file).unwrap().raw)
}

struct Desk {
    folder: tempfile::TempDir,
    file: PathBuf,
}

impl Desk {
    fn new(pictures: &[RgbaImage], times: &[u16]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.gif");
        std::fs::write(&file, written(pictures, times, Some(Repeat::Infinite))).unwrap();
        Self { folder, file }
    }

    fn job(&self, edit: &Edit) -> FileSave {
        FileSave {
            file: self.file.clone(),
            edit: Arc::new(edit.clone()),
            format: ClipFormat::Gif,
            settings: FileSettings::from(&RecorderSettings::default()),
            is_for_others: false,
        }
    }

    fn save(&self, edit: &Edit) -> (Vec<RgbaImage>, Vec<u16>) {
        let to = self.folder.path().join("b.gif");
        let halt = Halt::default();
        let written = save(&self.job(edit), None, &to, &halt, &mut |_| {}).unwrap();
        assert_eq!(written, Written::default());
        read(&to)
    }
}

fn moved_only(change: impl FnOnce(&mut TrackEdit)) -> Edit {
    let mut edit = Edit::default();
    edit.change_track(FILE, change);
    edit
}

#[test]
fn what_is_transparent_and_uneven_times_survive() {
    let (pictures, times) = (walking(8), [5, 40, 7, 0, 1, 2, 300, 10]);
    let desk = Desk::new(&pictures, &times);
    let (found, delays) = desk.save(&Edit::default());
    assert_eq!(delays, times);
    assert!(found == pictures);
    let data = std::fs::read(desk.folder.path().join("b.gif")).unwrap();
    assert!(data.windows(11).any(|part| part == b"NETSCAPE2.0"));
    // One that is played once stays that way.
    std::fs::write(&desk.file, written(&pictures, &times, None)).unwrap();
    desk.save(&Edit::default());
    let again = Times::read(&desk.folder.path().join("b.gif")).unwrap();
    assert_eq!(again.repeat, None);
}

#[test]
fn a_gif_is_trimmed_to_the_hundredth() {
    let pictures = walking(5);
    let desk = Desk::new(&pictures, &[10, 40, 7, 30, 13]);
    // It begins in the second picture and ends in the fourth.
    let edit = Edit {
        start_ms: 200,
        end_ms: Some(700),
        ..Edit::default()
    };
    let (found, delays) = desk.save(&edit);
    assert_eq!(delays, [30, 7, 13]);
    assert!(found == pictures[1..4]);
    // What is left of a picture would be too short to be seen.
    let edit = Edit {
        start_ms: 490,
        end_ms: Some(880),
        ..Edit::default()
    };
    assert_eq!(desk.save(&edit).1, [8, 31]);
    let nothing = Edit {
        start_ms: 990_000,
        ..Edit::default()
    };
    let to = desk.folder.path().join("c.gif");
    let job = desk.job(&nothing);
    let error = save(&job, None, &to, &Halt::default(), &mut |_| {}).unwrap_err();
    assert!(matches!(error, RecorderError::NothingToSave), "{error}");
    let halt = Halt::default();
    halt.set();
    save(&desk.job(&edit), None, &to, &halt, &mut |_| {}).unwrap_err();
    // Nothing is left behind.
    assert_eq!(desk.folder.path().read_dir().unwrap().count(), 2);
}

#[test]
fn a_gif_is_cropped_and_turned_without_a_new_color() {
    let pictures = walking(6);
    let desk = Desk::new(&pictures, &[9; 6]);
    let edit = moved_only(|track| {
        track.crop = Crop {
            left: 3.0 / 31.0,
            top: 1.0 / 17.0,
            right: 0.0,
            bottom: 5.0 / 17.0,
        };
        track.is_flipped = true;
        track.turn = 1;
    });
    let (found, _) = desk.save(&edit);
    let wanted = pictures.iter().map(|picture| {
        let part = imageops::crop_imm(picture, 3, 1, 28, 11).to_image();
        imageops::rotate90(&imageops::flip_horizontal(&part))
    });
    assert!(found == wanted.collect::<Vec<_>>());
    assert_eq!(found[0].dimensions(), (11, 28));
}

#[test]
fn a_smaller_gif_has_no_dark_edge() {
    let white = Rgba([250, 250, 250, 255]);
    let picture = RgbaImage::from_fn(40, 40, |x, y| match (x, y) {
        (7..33, 7..33) => white,
        _ => CLEAR,
    });
    let desk = Desk::new(&[picture], &[10]);
    let (found, _) = desk.save(&moved_only(|track| track.set_percent(50)));
    assert_eq!(found[0].dimensions(), (20, 20));
    let colors: HashSet<_> = found[0].pixels().map(|pixel| pixel.0).collect();
    let is_known = |[r, g, b, a]: &[u8; 4]| *a == 0 || [r, g, b].iter().all(|it| **it >= 248);
    assert!(
        colors.len() > 1 && colors.iter().all(is_known),
        "{colors:?}"
    );
}

/// Every picture has as many colors as fit, none of them those of the one before.
#[test]
fn all_colors_stay_if_there_is_room_for_them() {
    let picture =
        |green: u8| RgbaImage::from_fn(16, 16, |x, y| Rgba([(16 * y + x) as u8, green, 0, 255]));
    let pictures = [picture(0), picture(90), {
        // Half of it is as before, which leaves no color for a hole.
        let mut half = picture(90);
        for (x, _, pixel) in half.enumerate_pixels_mut() {
            pixel.0[2] = if x < 8 { 0 } else { 70 };
        }
        half
    }];
    let desk = Desk::new(&pictures, &[10, 10, 10]);
    assert!(desk.save(&Edit::default()).0 == pictures);
}

#[test]
fn too_many_colors_become_near_ones_and_holes_stay() {
    let picture = RgbaImage::from_fn(64, 64, |x, y| match (x / 8 + y / 8) % 5 {
        0 => CLEAR,
        _ => Rgba([(4 * x) as u8, (4 * y) as u8, (2 * (x + y)) as u8, 255]),
    });
    let desk = Desk::new(&[RgbaImage::new(64, 64)], &[10]);
    std::fs::write(
        &desk.file,
        written(std::slice::from_ref(&picture), &[10], None),
    )
    .unwrap();
    let (found, _) = read(&desk.file);
    let mut sum = 0;
    for (new, old) in found[0].pixels().zip(picture.pixels()) {
        assert_eq!(new.0[3], old.0[3]);
        let sides = new
            .0
            .iter()
            .zip(old.0)
            .map(|(a, b)| u32::from(a.abs_diff(b)));
        sum += sides.sum::<u32>();
    }
    let mean = f64::from(sum) / (64.0 * 64.0 * 3.0);
    assert!(mean < 6.0, "{mean}");
}

#[test]
fn what_is_cut_off_or_no_gif_is_said() {
    let desk = Desk::new(&walking(6), &[10; 6]);
    let whole = std::fs::read(&desk.file).unwrap();
    std::fs::write(&desk.file, &whole[..whole.len() * 2 / 3]).unwrap();
    let about = look(&desk.file, None).unwrap();
    assert!(about.damage.is_some());
    let to = desk.folder.path().join("b.gif");
    let job = desk.job(&Edit::default());
    let written = save(&job, None, &to, &Halt::default(), &mut |_| {}).unwrap();
    assert!(written.damage.is_some());
    let kept = read(&to).0;
    assert!((1..6).contains(&kept.len()) && kept[0] == walking(1)[0]);
    std::fs::write(&desk.file, b"GIF89a, or not").unwrap();
    save(&job, None, &to, &Halt::default(), &mut |_| {}).unwrap_err();
    // The old one stays.
    assert!(read(&to).0 == kept);
}

#[test]
fn a_player_is_told_a_rate_that_meets_every_picture() {
    assert_eq!(step_of(&[10, 40, 30]), 10);
    assert_eq!(step_of(&[7, 14]), 7);
    // No more than 50 per second, and at least one.
    assert_eq!(step_of(&[3, 4]), 2);
    assert_eq!(step_of(&[400, 800]), 100);
    assert_eq!(step_of(&[250]), 50);
    let desk = Desk::new(&walking(3), &[10, 40, 0]);
    let about = look(&desk.file, None).unwrap();
    assert_eq!(about.rate, FrameRate::new(10, 1));
    assert_eq!(about.end, Duration::from_millis(600));
    assert!(about.is_see_through && about.damage.is_none());
    // What ffmpeg makes of the shortest times differs.
    let times = Times {
        raw: vec![1, 20, 0],
        repeat: None,
        damage: None,
    };
    assert_eq!(times.seen(None), [10, 20, 10]);
    assert_eq!(times.seen(Some(Duration::from_millis(310))), [1, 20, 10]);
    assert_eq!(times.seen(Some(Duration::from_millis(400))), [10, 20, 10]);
}

fn hello(start_ms: u64, end_ms: u64) -> TextLayer {
    TextLayer {
        id: "one".into(),
        tile: FILE.into(),
        text: "Hello".into(),
        font: String::new(),
        bold: true,
        italic: false,
        color: Rgb::new(250, 240, 20),
        align: Default::default(),
        x: 0.5,
        y: 0.75,
        height: 0.25,
        wrap: 0.0,
        background: None,
        start_ms,
        end_ms,
    }
}

#[test]
#[ignore = "needs a font on the system"]
fn a_text_comes_and_goes_in_the_middle_of_a_picture() {
    let base = |color: Rgba<u8>| {
        RgbaImage::from_fn(160, 80, |x, y| match (x / 20 + y / 20) % 2 {
            0 => CLEAR,
            _ => color,
        })
    };
    let pictures = [base(RED), base(BLUE)];
    let desk = Desk::new(&pictures, &[100, 50]);
    let edit = Edit {
        texts: vec![hello(500, 1200)],
        ..Edit::default()
    };
    let (found, delays) = desk.save(&edit);
    // The step between two pictures is half a second here.
    assert_eq!(delays, [50, 50, 50]);
    assert!(found[0] == pictures[0]);
    let yellow = |picture: &RgbaImage| {
        let all = picture.enumerate_pixels();
        let all = all.filter(|(_, _, pixel)| pixel.0[0] > 200 && pixel.0[1] > 180);
        all.map(|(x, y, _)| (x, y)).collect::<Vec<_>>()
    };
    assert!(yellow(&found[0]).is_empty());
    for (found, before) in found[1..].iter().zip(&pictures) {
        let letters = yellow(found);
        assert!(letters.len() > 100, "{}", letters.len());
        assert!(letters.iter().all(|(_, y)| *y > 40), "in its lower half");
        // Letters are also where there was nothing.
        assert!(
            letters
                .iter()
                .any(|(x, y)| before.get_pixel(*x, *y).0[3] == 0)
        );
        // Everything above it is as it was.
        let above = |picture: &RgbaImage| imageops::crop_imm(picture, 0, 0, 160, 40).to_image();
        let same = above(found)
            .pixels()
            .zip(above(before).pixels())
            .all(|(a, b)| a.0[3] == b.0[3] && a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) < 12));
        assert!(same);
    }
}

fn ffmpeg() -> Ffmpeg {
    Ffmpeg::locate(None).unwrap()
}

#[test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn a_gif_is_played_and_becomes_a_film() {
    let big = |picture: &RgbaImage| imageops::resize(picture, 310, 170, FilterType::Nearest);
    let pictures: Vec<_> = walking(5).iter().map(big).collect();
    let desk = Desk::new(&pictures, &[10, 40, 20, 0, 30]);
    let media = FfmpegMedia::new(ffmpeg());
    let halt = Halt::default();
    let probe = media.probe(&desk.file, &halt).unwrap();
    assert!(probe.about.is_gif && probe.about.is_see_through);
    assert_eq!(probe.sounds, 0);
    assert_eq!(probe.end, Some(Duration::from_millis(1100)));
    let picture = probe.picture.unwrap();
    assert_eq!((picture.width, picture.height), (310, 170));
    assert_eq!(picture.fps, FrameRate::new(10, 1));

    let mut edit = moved_only(|track| {
        track.turn = 1;
        track.set_percent(50);
    });
    edit.start_ms = 100;
    let job = FileSave {
        format: ClipFormat::Mp4,
        ..desk.job(&edit)
    };
    let to = desk.folder.path().join("b.mp4");
    let writer = FfmpegWriter::new(EncoderCatalog::new(ffmpeg()));
    save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
    let film = media.probe(&to, &halt).unwrap();
    let picture = film.picture.unwrap();
    assert_eq!((picture.width, picture.height), (84, 154));
    let end = film.end.unwrap();
    assert!(
        end.abs_diff(Duration::from_secs(1)) <= Duration::from_millis(20),
        "{end:?}"
    );

    let to = desk.folder.path().join("c.gif");
    let job = desk.job(&edit);
    save_file(&media, &writer, &job, &to, &halt, &mut |_| {}).unwrap();
    let (found, delays) = read(&to);
    assert_eq!(delays, [40, 20, 0, 30]);
    assert_eq!(found[0].dimensions(), (85, 155));
    let probe = media.probe(&to, &halt).unwrap();
    assert_eq!(probe.end, Some(Duration::from_secs(1)));
}

#[test]
fn a_mark_comes_and_goes_and_is_turned_with_its_picture() {
    let blue = RgbaImage::from_pixel(61, 41, BLUE);
    let desk = Desk::new(&[blue.clone(), blue], &[100, 50]);
    let frame = Frame {
        center: (20.0, 10.0),
        size: (10.0, 6.0),
        tilt: 0.0,
    };
    let color = Rgb::new(RED.0[0], RED.0[1], RED.0[2]);
    let mark = Mark {
        shape: Shape::Rectangle(frame),
        color,
        width: 1.0,
        fill: Some(Fill {
            color,
            opacity: 1.0,
        }),
    };
    let mut layer = MarkLayer::new(FILE, (61, 41), mark);
    // The step between two pictures is half a second here.
    (layer.start_ms, layer.end_ms) = (Some(500), Some(1000));
    let mut edit = moved_only(|track| {
        track.crop.left = 10.0 / 61.0;
        track.turn = 1;
    });
    edit.marks = vec![layer];
    let (found, delays) = desk.save(&edit);
    assert_eq!(delays, [50, 50, 50]);
    // 51 by 41 is left, which stands on its side then: 10 rows above the middle of it, and 10 columns before.
    let red: Vec<_> = (found.iter())
        .map(|picture| {
            assert_eq!(picture.dimensions(), (41, 51));
            assert_eq!(*picture.get_pixel(10, 10), BLUE);
            *picture.get_pixel(41 - 10, 10) == RED
        })
        .collect();
    assert_eq!(red, [false, true, false]);
}
