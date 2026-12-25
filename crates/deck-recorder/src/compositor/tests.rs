use super::*;
use crate::scene::{Position, SceneItem};

const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255; 4];
const BLACK: [u8; 4] = [0, 0, 0, 255];

fn picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> VideoFrame {
    let data: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| pixel(x, y))
        .collect();
    VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO).unwrap()
}

/// Red and green above, blue and white below, each `side` pixels wide.
fn quarters(side: u32) -> VideoFrame {
    picture(side * 2, side * 2, |x, y| match (x < side, y < side) {
        (true, true) => RED,
        (false, true) => GREEN,
        (true, false) => BLUE,
        (false, false) => WHITE,
    })
}

fn spec() -> SourceSpec {
    SourceSpec::Camera { id: "x".into() }
}

fn scene(width: u32, height: u32, items: Vec<SceneItem>) -> Scene {
    let mut scene = Scene::new("test");
    scene.canvas = CanvasSize::new(width, height);
    scene.items = items;
    scene
}

fn draw(scene: &Scene, frame: &VideoFrame) -> VideoFrame {
    let frame = |_: &SourceSpec| Some(frame.clone());
    Compositor::new().render(scene, scene.canvas, Duration::ZERO, frame)
}

fn at(frame: &VideoFrame, x: u32, y: u32) -> [u8; 4] {
    let at = y as usize * frame.stride() + x as usize * 4;
    frame.data()[at..at + 4].try_into().unwrap()
}

fn corners(frame: &VideoFrame) -> [[u8; 4]; 4] {
    let (right, bottom) = (frame.width() - 1, frame.height() - 1);
    [
        at(frame, 0, 0),
        at(frame, right, 0),
        at(frame, 0, bottom),
        at(frame, right, bottom),
    ]
}

#[test]
fn own_size_is_exact() {
    let source = picture(50, 40, |x, y| {
        [x as u8 * 3, y as u8 * 5, (x * y) as u8, 255]
    });
    let mut scene = scene(60, 50, vec![SceneItem::new(spec(), 7.0, 3.0, 50.0, 40.0)]);
    scene.background = Rgb::new(9, 8, 7);
    let out = draw(&scene, &source);
    for y in 0..50 {
        for x in 0..60 {
            let inside = (7..57).contains(&x) && (3..43).contains(&y);
            let want = if inside {
                at(&source, x - 7, y - 3)
            } else {
                [7, 8, 9, 255]
            };
            assert_eq!(at(&out, x, y), want, "{x},{y}");
        }
    }
}

#[test]
fn turns_clockwise_after_flipping() {
    let draw = |rotation, horizontal, vertical| {
        let mut item = SceneItem::new(spec(), 0.0, 0.0, 64.0, 64.0);
        item.rotation = rotation;
        item.flip = Flip {
            horizontal,
            vertical,
        };
        corners(&draw(&scene(64, 64, vec![item]), &quarters(8)))
    };
    use Rotation::{Half, None, Quarter, ThreeQuarters};
    assert_eq!(draw(None, false, false), [RED, GREEN, BLUE, WHITE]);
    assert_eq!(draw(Quarter, false, false), [BLUE, RED, WHITE, GREEN]);
    assert_eq!(draw(Half, false, false), [WHITE, BLUE, GREEN, RED]);
    assert_eq!(draw(ThreeQuarters, false, false), [GREEN, WHITE, RED, BLUE]);
    assert_eq!(draw(None, true, false), [GREEN, RED, WHITE, BLUE]);
    assert_eq!(draw(None, false, true), [BLUE, WHITE, RED, GREEN]);
    // Mirrored it is green, red, white, blue; then turned.
    assert_eq!(draw(Quarter, true, false), [WHITE, GREEN, BLUE, RED]);
}

#[test]
fn turning_keeps_the_box_and_the_shape() {
    // 40x20 on its side fills 20x40 in the middle of the box.
    let mut item = SceneItem::new(spec(), 0.0, 0.0, 60.0, 40.0);
    item.rotation = Rotation::Quarter;
    let out = draw(&scene(60, 40, vec![item]), &picture(40, 20, |_, _| RED));
    let row: Vec<u32> = (0..60).filter(|x| at(&out, *x, 20) == RED).collect();
    assert_eq!((row[0], row.len()), (20, 20));
}

#[test]
fn fit_modes() {
    let wide = picture(
        80,
        20,
        |x, _| if (20..60).contains(&x) { GREEN } else { RED },
    );
    let draw = |fit| {
        let mut item = SceneItem::new(spec(), 0.0, 0.0, 40.0, 40.0);
        item.fit = fit;
        draw(&scene(40, 40, vec![item]), &wide)
    };
    let contain = draw(FitMode::Contain);
    let column: Vec<u32> = (0..40).filter(|y| at(&contain, 20, *y) != BLACK).collect();
    assert_eq!((column[0], column.len()), (15, 10));
    let cover = draw(FitMode::Cover);
    assert_eq!(corners(&cover), [GREEN; 4], "the red ends are cut off");
    let stretch = draw(FitMode::Stretch);
    assert_eq!((at(&stretch, 0, 0), at(&stretch, 20, 39)), (RED, GREEN));
}

#[test]
fn crop_does_not_bleed() {
    let mut item = SceneItem::new(spec(), 0.0, 0.0, 100.0, 100.0);
    item.crop = Crop {
        left: 0.5,
        bottom: 0.5,
        ..Crop::default()
    };
    let out = draw(&scene(100, 100, vec![item.clone()]), &quarters(8));
    assert!(out.data().as_chunks::<4>().0.iter().all(|p| *p == GREEN));
    item.crop.right = 0.6;
    let out = draw(&scene(100, 100, vec![item]), &quarters(8));
    assert_eq!(corners(&out), [BLACK; 4], "nothing is left to show");
}

#[test]
fn blends_with_opacity_and_alpha() {
    let half = picture(4, 4, |_, _| [0, 0, 128, 128]);
    let mut item = SceneItem::new(spec(), 0.0, 0.0, 4.0, 4.0);
    let mut below = scene(4, 4, vec![item.clone()]);
    below.background = Rgb::new(0, 0, 255);
    let close = |got: [u8; 4], want: [u8; 4]| {
        assert!(
            got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
            "{got:?} {want:?}"
        );
    };
    close(at(&draw(&below, &half), 1, 1), [127, 0, 128, 255]);
    item.opacity = 0.5;
    below.items = vec![item];
    close(at(&draw(&below, &half), 1, 1), [191, 0, 64, 255]);
    close(at(&draw(&below, &quarters(2)), 0, 0), [128, 0, 128, 255]);
}

#[test]
fn rounds_corners() {
    let mut item = SceneItem::new(spec(), 0.0, 0.0, 40.0, 40.0);
    item.corner_radius = 10.0;
    let out = draw(&scene(40, 40, vec![item]), &picture(40, 40, |_, _| WHITE));
    assert_eq!(corners(&out), [BLACK; 4]);
    assert_eq!(
        (at(&out, 20, 0), at(&out, 0, 20), at(&out, 3, 3)),
        (WHITE, WHITE, WHITE)
    );
    // The missing area is that of a square minus its circle.
    let sum: u32 = out
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from(p[0]))
        .sum();
    let missing = 1600.0 - f64::from(sum) / 255.0;
    assert!(
        (missing - (4.0 - std::f64::consts::PI) * 100.0).abs() < 3.0,
        "{missing}"
    );
}

#[test]
fn shrinking_averages() {
    // A checkerboard of single pixels becomes an even gray.
    let board = picture(
        200,
        200,
        |x, y| if (x + y) % 2 == 0 { WHITE } else { BLACK },
    );
    let item = SceneItem::new(spec(), 0.0, 0.0, 30.0, 30.0);
    let out = draw(&scene(30, 30, vec![item]), &board);
    for pixel in out.data().as_chunks::<4>().0 {
        assert!((124..=131).contains(&pixel[0]), "{pixel:?}");
    }
}

#[test]
fn enlarging_interpolates() {
    let source = picture(2, 1, |x, _| if x == 0 { BLACK } else { WHITE });
    let mut item = SceneItem::new(spec(), 0.0, 0.0, 200.0, 4.0);
    item.fit = FitMode::Stretch;
    let out = draw(&scene(200, 4, vec![item]), &source);
    let row: Vec<u8> = (0..200).map(|x| at(&out, x, 2)[0]).collect();
    assert!(row.is_sorted());
    assert_eq!((row[0], row[199]), (0, 255));
    assert!((126..=129).contains(&row[100]), "{}", row[100]);
}

#[test]
fn items_may_leave_the_canvas() {
    for (x, y) in [(-30.0, -30.0), (30.0, 30.0), (-1e9, 0.0), (f32::NAN, 0.0)] {
        for turn in [Rotation::None, Rotation::Quarter] {
            let mut item = SceneItem::new(spec(), x, y, 60.0, 60.0);
            item.rotation = turn;
            draw(&scene(40, 40, vec![item]), &quarters(9));
        }
    }
    // The visible quarter of an item that sticks out at the top left is its bottom right one.
    let item = SceneItem::new(spec(), -40.0, -40.0, 80.0, 80.0);
    let out = draw(&scene(40, 40, vec![item]), &quarters(40));
    assert_eq!(corners(&out), [WHITE; 4]);
    // An item of absurd size costs no more than the canvas.
    let item = SceneItem::new(spec(), -5e5, -5e5, 1e6, 1e6);
    draw(&scene(40, 40, vec![item]), &quarters(40));
}

#[test]
fn another_canvas_shape_is_letterboxed() {
    let mut wide = scene(80, 40, Vec::new());
    wide.background = Rgb::new(255, 255, 255);
    let out = Compositor::new().render(&wide, CanvasSize::new(40, 40), Duration::ZERO, |_| None);
    let column: Vec<u32> = (0..40).filter(|y| at(&out, 5, *y) == WHITE).collect();
    assert_eq!((column[0], column.len()), (10, 20));

    // Items that leave the canvas do not reach into the borders, at any scale and also turned.
    wide.background = Rgb::new(0, 0, 0);
    for rotation in [Rotation::None, Rotation::Quarter] {
        let mut item = SceneItem::new(spec(), -20.0, -40.0, 120.0, 120.0);
        item.fit = FitMode::Stretch;
        item.rotation = rotation;
        wide.items = vec![item];
        let white = picture(60, 60, |_, _| WHITE);
        for (size, inside) in [((40, 40), (0..40, 10..30)), ((160, 40), (40..120, 0..40))] {
            let size = CanvasSize::new(size.0, size.1);
            let mut compositor = Compositor::new();
            let frame = |_: &SourceSpec| Some(white.clone());
            let out = compositor.render(&wide, size, Duration::ZERO, frame);
            for (x, y) in (0..size.height).flat_map(|y| (0..size.width).map(move |x| (x, y))) {
                let want = match inside.0.contains(&x) && inside.1.contains(&y) {
                    true => WHITE,
                    false => BLACK,
                };
                assert_eq!(at(&out, x, y), want, "{x},{y} of {size:?}");
            }
        }
    }
}

#[test]
fn layers_follow_frames_and_changes() {
    let mut compositor = Compositor::new();
    let mut scene = scene(8, 8, vec![SceneItem::new(spec(), 0.0, 0.0, 4.0, 4.0)]);
    let (red, green) = (picture(9, 9, |_, _| RED), picture(9, 9, |_, _| GREEN));
    let mut draw = |scene: &Scene, frame: Option<&VideoFrame>| {
        let out = compositor.render(scene, scene.canvas, Duration::ZERO, |_| frame.cloned());
        (at(&out, 1, 1), at(&out, 6, 6))
    };
    assert_eq!(draw(&scene, Some(&red)), (RED, BLACK));
    assert_eq!(draw(&scene, Some(&red)), (RED, BLACK));
    assert_eq!(draw(&scene, Some(&green)), (GREEN, BLACK));
    assert_eq!(draw(&scene, None), (BLACK, BLACK));
    scene.items[0].position = Position { x: 4.0, y: 4.0 };
    assert_eq!(draw(&scene, Some(&green)), (BLACK, GREEN));
    scene.items[0].visible = false;
    assert_eq!(draw(&scene, Some(&green)), (BLACK, BLACK));
}

#[test]
fn draws_yuv_and_mixes() {
    let compositor = Compositor::new();
    let nv12 = picture(16, 16, |_, _| GREEN)
        .convert_to(PixelFormat::Nv12)
        .unwrap();
    let item = SceneItem::new(spec(), 0.0, 0.0, 16.0, 16.0);
    let green = draw(&scene(16, 16, vec![item]), &nv12);
    assert!(at(&green, 8, 8)[1] > 250 && at(&green, 8, 8)[0] < 5);
    let red = draw(&scene(16, 16, Vec::new()), &nv12);
    let mixed = compositor.mix(&red, &green, 0.5);
    assert!((126..=129).contains(&at(&mixed, 3, 3)[1]));
    assert_eq!(compositor.mix(&red, &green, 1.0), green);
}
