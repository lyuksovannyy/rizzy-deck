use super::*;
use crate::drawing::{Fill, Frame, Mark, Shape};
use crate::pacing::FrameRate;
use crate::takes::media::PictureInfo;
use deck_core::media::PixelFormat;

const SECOND: Duration = Duration::from_secs(1);
const LARGE: CanvasSize = CanvasSize::new(1280, 720);

fn video(size: CanvasSize) -> EditedVideo<'static> {
    EditedVideo {
        id: "Game",
        picture: PictureInfo {
            width: size.width,
            height: size.height,
            fps: Some(FrameRate::FPS_60),
        },
    }
}

fn gray(size: CanvasSize) -> VideoFrame {
    let CanvasSize { width, height } = size;
    let mut data = vec![126; (width * height) as usize];
    data.resize(data.len() * 3 / 2, 128);
    VideoFrame::packed(width, height, PixelFormat::Nv12, data, Duration::ZERO).unwrap()
}

fn with(text: TextLayer) -> Edit {
    Edit {
        texts: vec![text],
        ..Edit::default()
    }
}

fn ask(edit: &Edit, size: CanvasSize, at: Duration) -> DrawAsk<'_> {
    DrawAsk {
        edit,
        video: video(LARGE),
        size,
        length: 10 * SECOND,
        at,
    }
}

/// Which rows of a picture, as shares of its height, have letters in them: white on black.
fn lines(picture: &VideoFrame) -> Vec<(f32, f32)> {
    let height = picture.height() as f32;
    let mut found: Vec<(f32, f32)> = Vec::new();
    let mut is_in = false;
    for (y, row) in picture.rows(0).enumerate() {
        let has_ink = row.as_chunks::<4>().0.iter().any(|pixel| pixel[1] > 180);
        let y = y as f32 / height;
        match (has_ink, is_in) {
            (true, false) => found.push((y, y)),
            (true, true) => found.last_mut().unwrap().1 = y,
            _ => {}
        }
        is_in = has_ink;
    }
    found
}

#[test]
fn a_crop_is_drawn_in_any_size() {
    let mut edit = Edit::default();
    edit.change_track("Game", |track| track.crop.right = 0.5);
    // White at the left, black at the right.
    let row = [[255; 4 * 320], [0; 4 * 320]].concat();
    let whole = VideoFrame::packed(
        640,
        480,
        PixelFormat::Bgra8,
        row.repeat(480),
        Duration::ZERO,
    );
    let size = CanvasSize::new(80, 120);
    let ask = DrawAsk {
        video: video(CanvasSize::new(640, 480)),
        ..ask(&edit, size, Duration::ZERO)
    };
    let drawn = VideoDrawer::new().draw(&ask, &whole.unwrap()).unwrap();
    assert_eq!((drawn.width(), drawn.height()), (80, 120));
    assert!(drawn.data().iter().all(|byte| *byte == 255));
}

#[test]
fn what_has_not_changed_is_not_drawn_again() {
    let picture = gray(LARGE);
    let mut drawer = VideoDrawer::new();
    let mut edit = with(TextLayer::new("Game", 2 * SECOND, 10 * SECOND));
    let size = CanvasSize::new(320, 180);
    assert!(drawer.draw(&ask(&edit, size, SECOND), &picture).is_some());
    assert!(drawer.boxes().is_empty());
    let later = SECOND + SECOND / 2;
    assert!(drawer.draw(&ask(&edit, size, later), &picture).is_none());
    // It comes, and is another one.
    let at = 2 * SECOND;
    assert!(drawer.draw(&ask(&edit, size, at), &picture).is_some());
    assert_eq!(drawer.boxes()[0].id, edit.texts[0].id);
    assert!(drawer.draw(&ask(&edit, size, at), &picture).is_none());
    edit.texts[0].x = 0.2;
    assert!(drawer.draw(&ask(&edit, size, at), &picture).is_some());
    // One that is on another video changes nothing here.
    edit.texts
        .push(TextLayer::new("Camera", SECOND, 10 * SECOND));
    assert!(drawer.draw(&ask(&edit, size, at), &picture).is_none());
}

#[test]
#[ignore = "needs a font on the system"]
fn lines_break_the_same_at_every_size() {
    let mut text = TextLayer::new("Game", Duration::ZERO, 10 * SECOND);
    text.text = "A text that is so long that it does not fit into one line of this video".into();
    (text.y, text.height, text.wrap) = (0.5, 0.08, 0.37);
    let edit = with(text);
    let at = |width: u32| {
        let size = CanvasSize::new(width, width * 9 / 16);
        let mut drawer = VideoDrawer::new();
        let picture = drawer.draw(&ask(&edit, size, SECOND), &gray(size)).unwrap();
        (lines(&picture), drawer.boxes().to_vec())
    };
    let (large, boxes) = at(1280);
    assert!(large.len() >= 4, "{large:?}");
    for width in [640, 480, 1920] {
        let (other, other_boxes) = at(width);
        assert_eq!(other_boxes, boxes);
        assert_eq!(other.len(), large.len(), "{width}: {other:?} and {large:?}");
        for (a, b) in large.iter().zip(&other) {
            assert!(
                (a.0 - b.0).abs() < 0.012,
                "{width}: {other:?} and {large:?}"
            );
            assert!(
                (a.1 - b.1).abs() < 0.012,
                "{width}: {other:?} and {large:?}"
            );
        }
    }
    // The box is as wide as the lines may be, and the same again when it is set from its width.
    let mut same = edit.texts[0].clone();
    same.wrap_box(boxes[0].width, LARGE);
    assert_eq!(same.source(LARGE), edit.texts[0].source(LARGE));
}

#[test]
#[ignore = "needs a font on the system"]
fn a_text_lies_in_its_box_on_its_background() {
    let mut text = TextLayer::new("Game", Duration::ZERO, 10 * SECOND);
    (text.x, text.y, text.font) = (0.25, 0.5, "No such font".into());
    let mut edit = with(text);
    let mut drawer = VideoDrawer::new();
    let draw = |drawer: &mut VideoDrawer, edit: &Edit| {
        let picture = drawer.draw(&ask(edit, LARGE, SECOND), &gray(LARGE));
        picture.unwrap()
    };
    // Another font takes the place of one that is not there.
    let drawn = draw(&mut drawer, &edit);
    assert!(!lines(&drawn).is_empty());
    let place = drawer.boxes()[0].clone();
    let is_black = |picture: &VideoFrame, x: f32, y: f32| {
        let (x, y) = (320.0 + x, 360.0 + y);
        let row = picture.rows(0).nth(y as usize).unwrap();
        row[x as usize * 4 + 1] < 8
    };
    let (right, down) = (place.width / 2.0, place.height / 2.0);
    for (x, y) in [(right, 0.0), (-right, 0.0), (0.0, down), (0.0, -down)] {
        assert!(is_black(&drawn, x * 0.96, y * 0.94), "{place:?}");
        let (x, y) = (x + x.signum() * 3.0, y + y.signum() * 3.0);
        let is_beside = x.abs() > right || y.abs() > down;
        assert!(!is_beside || !is_black(&drawn, x, y), "{place:?}");
    }
    edit.texts[0].background = None;
    let drawn = draw(&mut drawer, &edit);
    assert!(!is_black(&drawn, -right * 0.96, 0.0));
    assert_eq!(drawer.boxes()[0], place);

    // Two of them, the later one above.
    let mut second = edit.texts[0].copied();
    second.background = Some(Rgb::new(255, 0, 0));
    edit.texts.push(second);
    let drawn = draw(&mut drawer, &edit);
    let ids: Vec<_> = drawer.boxes().iter().map(|own| own.id.clone()).collect();
    assert_eq!(ids, [&*edit.texts[0].id, &*edit.texts[1].id]);
    let row = drawn.rows(0).nth(360).unwrap();
    let at = (320.0 - right * 0.96) as usize * 4;
    assert!(row[at + 2] > 200 && row[at] < 50);
}

#[test]
#[ignore = "needs a font on the system"]
fn an_encoder_gets_every_pixel_beside_a_text_as_it_was() {
    let size = CanvasSize::new(640, 360);
    let mut data = Vec::new();
    let mut seed = 7_u32;
    data.resize_with(640 * 360 * 3 / 2, || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        16 + (seed >> 24) as u8 % 200
    });
    let noise = VideoFrame::packed(640, 360, PixelFormat::Nv12, data, Duration::ZERO).unwrap();
    let edit = with(TextLayer::new("Game", SECOND, 10 * SECOND));
    let mut drawer = VideoDrawer::new();
    let at = |at| DrawAsk {
        video: video(size),
        ..ask(&edit, size, at)
    };
    let out = drawer.draw_nv12(&at(Duration::ZERO), &noise);
    assert!(out == *noise.data(), "there is no text yet");
    let out = drawer.draw_nv12(&at(SECOND), &noise);
    assert_eq!(out.len(), noise.data().len());
    let changed: Vec<usize> = (0..640 * 360)
        .filter(|n| out[*n] != noise.data()[*n])
        .collect();
    let place = &drawer.boxes()[0];
    let rows = (changed[0] / 640, changed[changed.len() - 1] / 640);
    let (top, bottom) = (324.0 - place.height / 2.0, 324.0 + place.height / 2.0);
    assert!((rows.0 as f32 - top).abs() <= 3.0 && (rows.1 as f32 - bottom).abs() <= 3.0);
    let is_in = |n: &usize| ((n % 640) as f32 - 320.0).abs() <= place.width / 2.0 + 3.0;
    assert!(changed.iter().all(is_in));
    assert!(changed.len() as f32 > place.width * place.height * 0.5);
}

/// Every value is another one, and all are those of a video.
fn noise(size: CanvasSize) -> VideoFrame {
    let CanvasSize { width, height } = size;
    let mut seed = 7_u32;
    let mut data = Vec::new();
    data.resize_with((width * height * 3 / 2) as usize, || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        16 + (seed >> 24) as u8 % 200
    });
    VideoFrame::packed(width, height, PixelFormat::Nv12, data, Duration::ZERO).unwrap()
}

#[test]
fn a_cropped_video_keeps_its_pixels() {
    let own = CanvasSize::new(640, 360);
    let picture = noise(own);
    let mut edit = Edit::default();
    let crop = crate::scene::Crop {
        left: 0.1001,
        top: 0.25,
        right: 0.3,
        bottom: 0.05,
    };
    edit.change_track("Game", |track| track.crop = crop);
    let ask = DrawAsk {
        video: video(own),
        ..ask(&edit, CanvasSize::new(384, 252), SECOND)
    };
    assert_eq!(ask.video.canvas(&edit), ask.size);
    let out = VideoDrawer::new().draw_nv12(&ask, &picture);
    assert_eq!(out.len(), 384 * 252 * 3 / 2);
    let at = |x: usize, y: usize| picture.data()[y * 640 + x];
    assert_eq!((out[0], out[384 * 252 - 1]), (at(64, 90), at(447, 341)));
    // The colors of the same place.
    assert_eq!(out[384 * 252], at(64, 360 + 45));
    // The player shows the same, also without a pixel between two others.
    let shown = VideoDrawer::new().draw(&ask, &picture).unwrap();
    let saved = VideoFrame::packed(384, 252, PixelFormat::Nv12, out, SECOND).unwrap();
    let (_, mean) = difference(&shown, &saved);
    // But for the colors at the edges, which are between those of two pixels.
    assert!(mean < 0.5, "{mean}");
}

#[test]
fn a_fade_goes_over_everything_in_both() {
    let own = CanvasSize::new(640, 360);
    // Fields of 20 by 20, some of them in colors that no screen has.
    let field = |x: u32, y: u32| (x / 20 * 53 + y / 20 * 97) % 200;
    let luma = (0..360).flat_map(|y| (0..640).map(move |x| 16 + field(x, y) as u8));
    let chroma =
        (0..180).flat_map(|y| (0..640).map(move |x| 28 + field(x & !1, 2 * y + x % 2 * 80) as u8));
    let data: Vec<u8> = luma.chain(chroma).collect();
    let picture = VideoFrame::packed(640, 360, PixelFormat::Nv12, data, Duration::ZERO).unwrap();
    let mut edit = Edit {
        fade_in_ms: 2000,
        fade_out_ms: 1000,
        ..Edit::default()
    };
    edit.change_track("Game", |track| track.look.saturation = -0.5);
    let ask = |at| DrawAsk {
        video: video(own),
        ..ask(&edit, own, at)
    };
    let mut drawer = VideoDrawer::new();
    let black = drawer.draw(&ask(Duration::ZERO), &picture).unwrap();
    assert!(
        black
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 0, 255])
    );
    let out = drawer.draw_nv12(&ask(Duration::ZERO), &picture);
    assert!(
        out[..640 * 360].iter().all(|v| *v == 16) && out[640 * 360..].iter().all(|v| *v == 128)
    );
    for at in [SECOND / 2, SECOND, 3 * SECOND, 9 * SECOND + SECOND / 2] {
        let shown = drawer.draw(&ask(at), &picture).unwrap();
        let saved = drawer.draw_nv12(&ask(at), &picture);
        let saved = VideoFrame::packed(640, 360, PixelFormat::Nv12, saved, at).unwrap();
        let (_, mean) = difference(&shown, &saved);
        assert!(mean < 1.0, "at {at:?}: {mean}");
    }
    // With every picture it is another one, also if the video stands still, and then no more.
    let next = 3 * SECOND + SECOND / 60;
    assert!(drawer.draw(&ask(next), &picture).is_some());
    assert!(drawer.draw(&ask(next + SECOND), &picture).is_none());
    let same = drawer.draw_nv12(&ask(next), &picture);
    assert_eq!(
        drawer.draw_nv12(&ask(next + SECOND), &picture).as_ptr(),
        same.as_ptr()
    );
}

#[test]
fn a_look_changes_a_small_picture_as_a_large_one() {
    let mut edit = Edit::default();
    edit.change_track("Game", |track| {
        track.look = Look {
            brightness: 0.1,
            contrast: 0.3,
            saturation: 0.5,
            blur: 0.3,
        };
    });
    // A bright field with an edge on a dark ground.
    let field = |size: CanvasSize| {
        let CanvasSize { width, height } = size;
        let is_in = |x: u32, y: u32| x * 3 > width && y * 3 > height;
        let luma =
            (0..height).flat_map(|y| (0..width).map(move |x| if is_in(x, y) { 170 } else { 60 }));
        let mut data: Vec<u8> = luma.collect();
        for y in 0..height / 2 {
            data.extend((0..width / 2).flat_map(|x| {
                if is_in(2 * x, 2 * y) {
                    [110, 150]
                } else {
                    [128; 2]
                }
            }));
        }
        VideoFrame::packed(width, height, PixelFormat::Nv12, data, Duration::ZERO).unwrap()
    };
    let (large, small) = (LARGE, CanvasSize::new(320, 180));
    let of = |size| {
        let drawn = VideoDrawer::new().draw(&ask(&edit, small, SECOND), &field(size));
        drawn.unwrap()
    };
    let (_, mean) = difference(&of(large), &of(small));
    assert!(mean < 1.0, "{mean}");
}

#[test]
fn a_turned_video_keeps_its_pixels_and_looks_as_it_is_shown() {
    let own = CanvasSize::new(640, 360);
    // Large patches, as the colors at an edge are between those of two pixels.
    let mut data = Vec::new();
    for (rows, width, steps) in [(360, 640, 80), (180, 640, 40)] {
        for y in 0..rows {
            data.extend((0..width).map(|x| match rows {
                360 => 40 + (x / steps * 20 + y / steps * 5) as u8,
                _ => 100 + (x % 2 * 40 + x / 2 / steps * 5 + y / steps * 7) as u8,
            }));
        }
    }
    let picture = VideoFrame::packed(640, 360, PixelFormat::Nv12, data, Duration::ZERO).unwrap();
    let at = |x: usize, y: usize| picture.data()[y * 640 + x];
    // The place of the first pixel of the result, before it was turned.
    for (turns, is_flipped, (x, y)) in [
        (1, false, (64, 359)),
        (2, false, (639, 359)),
        (-1, false, (639, 0)),
        (0, true, (639, 0)),
        // Turned first, and then mirrored as it is seen.
        (1, true, (64, 0)),
    ] {
        let mut edit = Edit::default();
        edit.change_track("Game", |track| {
            // Turned to the side, what is cut off does not turn with it.
            (track.crop.left, track.crop.bottom) = (0.1, 0.0);
            track.turn_by(turns);
            if is_flipped {
                track.flip();
            }
        });
        let canvas = video(own).canvas(&edit);
        let is_on_side = turns % 2 != 0;
        let wanted = if is_on_side { (360, 576) } else { (576, 360) };
        assert_eq!((canvas.width, canvas.height), wanted);
        let ask = DrawAsk {
            video: video(own),
            ..ask(&edit, canvas, SECOND)
        };
        let out = VideoDrawer::new().draw_nv12(&ask, &picture);
        assert_eq!(out[0], at(x, y), "{turns} {is_flipped}");
        let shown = VideoDrawer::new().draw(&ask, &picture).unwrap();
        let saved = VideoFrame::packed(wanted.0, wanted.1, PixelFormat::Nv12, out, SECOND).unwrap();
        let (most, mean) = difference(&shown, &saved);
        assert!(mean < 1.0, "{turns} {is_flipped}: {mean}, {most} at most");
    }
}

#[test]
fn turning_and_mirroring_are_about_what_is_seen() {
    let mut track = TrackEdit::default();
    track.turn_by(1);
    track.flip();
    track.flip();
    assert_eq!((track.turn, track.is_flipped), (1, false));
    track.turn_by(-2);
    assert_eq!(track.turn, 3);
    track.turn_by(1);
    assert!(track.is_seen_as_recorded());
    // Mirrored, turned, mirrored again: turned the other way.
    track.flip();
    track.turn_by(1);
    track.flip();
    assert_eq!((track.turn, track.is_flipped), (3, false));
}

/// A filled red rectangle on a video of this size, from one corner to the other.
fn patch_of(size: CanvasSize, from: (f32, f32), to: (f32, f32)) -> MarkLayer {
    let frame = Frame {
        center: (f32::midpoint(from.0, to.0), f32::midpoint(from.1, to.1)),
        size: (to.0 - from.0, to.1 - from.1),
        tilt: 0.0,
    };
    let red = Rgb::new(255, 0, 0);
    let mark = Mark {
        shape: Shape::Rectangle(frame),
        color: red,
        width: 2.0,
        fill: Some(Fill {
            color: red,
            opacity: 1.0,
        }),
    };
    MarkLayer::new("Game", (size.width, size.height), mark)
}

fn is_red(picture: &VideoFrame, x: u32, y: u32) -> bool {
    let row = picture.rows(0).nth(y as usize).unwrap();
    let pixel = &row[x as usize * 4..][..4];
    pixel[2] > 200 && pixel[1] < 60
}

#[test]
fn a_mark_stays_on_what_it_is_about() {
    let own = CanvasSize::new(640, 360);
    let mark = patch_of(own, (100.0, 60.0), (140.0, 80.0));
    let of = |edit: &Edit, size: Option<CanvasSize>| {
        let canvas = video(own).canvas(edit);
        let ask = DrawAsk {
            video: video(own),
            ..ask(edit, size.unwrap_or(canvas), SECOND)
        };
        let shown = VideoDrawer::new().draw(&ask, &gray(own)).unwrap();
        let bytes = VideoDrawer::new().draw_nv12(&ask, &gray(own));
        let CanvasSize { width, height } = ask.size;
        let saved = VideoFrame::packed(width, height, PixelFormat::Nv12, bytes, SECOND).unwrap();
        let (_, mean) = difference(&shown, &saved);
        assert!(mean < 1.0, "{mean}");
        shown
    };
    let mut edit = Edit {
        marks: vec![mark],
        ..Edit::default()
    };
    // The middle of it, and a place beside it.
    let check = |edit: &Edit, (x, y): (u32, u32), beside: (u32, u32)| {
        let picture = of(edit, None);
        assert!(is_red(&picture, x, y), "{:?}", edit.tracks);
        assert!(!is_red(&picture, beside.0, beside.1), "{:?}", edit.tracks);
    };
    check(&edit, (120, 70), (120, 100));
    // 64 columns and 36 rows are cut off.
    edit.change_track("Game", |track| {
        (track.crop.left, track.crop.top) = (0.1, 0.1);
    });
    check(&edit, (56, 34), (120, 70));
    // 576 by 324 is left, which is mirrored and turned as it is seen.
    edit.change_track("Game", TrackEdit::flip);
    check(&edit, (576 - 56, 34), (56, 34));
    edit.change_track("Game", |track| track.turn_by(1));
    check(&edit, (324 - 34, 576 - 56), (34, 56));
    edit.change_track("Game", |track| track.turn_by(1));
    check(&edit, (56, 324 - 34), (576 - 56, 34));
    edit.change_track("Game", |track| track.turn_by(1));
    check(&edit, (34, 56), (324 - 34, 576 - 56));
    // Made smaller, it is as much smaller.
    let small = of(&edit, Some(CanvasSize::new(162, 288)));
    assert!(is_red(&small, 17, 28) && !is_red(&small, 40, 28));
    // Drawn on a video of twice the size, as a later file of the same source may have.
    let mut edit = Edit::default();
    let double = CanvasSize::new(1280, 720);
    edit.marks = vec![patch_of(double, (200.0, 120.0), (280.0, 160.0))];
    check(&edit, (120, 70), (200, 120));
}

#[test]
fn an_encoder_gets_every_pixel_beside_a_mark_as_it_was() {
    let size = CanvasSize::new(640, 360);
    let mut layer = patch_of(size, (100.0, 60.0), (500.0, 300.0));
    // Only its line.
    layer.mark.fill = None;
    let edit = Edit {
        marks: vec![layer],
        ..Edit::default()
    };
    let noise = noise(size);
    let ask = DrawAsk {
        video: video(size),
        ..ask(&edit, size, SECOND)
    };
    let out = VideoDrawer::new().draw_nv12(&ask, &noise);
    let is_same = |x: usize, y: usize| out[y * 640 + x] == noise.data()[y * 640 + x];
    assert!(
        (150..450).all(|x| (110..250).all(|y| is_same(x, y))),
        "its middle"
    );
    assert!((0..640).all(|x| (0..50).chain(320..360).all(|y| is_same(x, y))));
    assert!((60..300).any(|y| !is_same(100, y)));
}

#[test]
fn a_mark_comes_and_goes() {
    let own = CanvasSize::new(640, 360);
    let mut edit = Edit {
        marks: vec![patch_of(own, (100.0, 60.0), (140.0, 80.0))],
        ..Edit::default()
    };
    let mut drawer = VideoDrawer::new();
    let picture = gray(own);
    let mut is_there = |edit: &Edit, at: Duration| {
        let ask = DrawAsk {
            video: video(own),
            ..ask(edit, own, at)
        };
        let shown = drawer.draw(&ask, &picture);
        shown.map(|shown| is_red(&shown, 120, 70))
    };
    assert_eq!(is_there(&edit, Duration::ZERO), Some(true));
    assert_eq!(is_there(&edit, 9 * SECOND), None, "nothing is new");
    (edit.marks[0].start_ms, edit.marks[0].end_ms) = (Some(2000), Some(4000));
    assert_eq!(is_there(&edit, SECOND), Some(false));
    assert_eq!(is_there(&edit, 2 * SECOND), Some(true));
    assert_eq!(is_there(&edit, 4 * SECOND), Some(false));
    let is_drawn_on = |edit: &Edit, from: u32, to: u32| {
        edit.is_drawn_on("Game", &(from * SECOND..to * SECOND), 9 * SECOND)
    };
    assert!(!is_drawn_on(&edit, 0, 2) && is_drawn_on(&edit, 0, 3) && !is_drawn_on(&edit, 4, 9));
    // Another color is another picture, also at the same place.
    is_there(&edit, 3 * SECOND);
    edit.marks[0].mark.fill = None;
    assert_eq!(is_there(&edit, 3 * SECOND), Some(false));
}
