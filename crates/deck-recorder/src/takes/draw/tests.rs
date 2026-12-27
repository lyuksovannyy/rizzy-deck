use super::*;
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
    let mut out = Vec::new();
    drawer.draw_nv12(&at(Duration::ZERO), &noise, &mut out);
    assert!(out == *noise.data(), "there is no text yet");
    drawer.draw_nv12(&at(SECOND), &noise, &mut out);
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
