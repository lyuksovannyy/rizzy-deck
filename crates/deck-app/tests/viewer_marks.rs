//! Drawing on pictures and covering parts of them in the viewer, with files, a trash and a clipboard of the test.

#[path = "support/editor.rs"]
mod editor;
#[path = "support/menu.rs"]
mod menu;
#[path = "support/viewer.rs"]
mod support;

use deck_clipboard::Kind;
use deck_clipboard::content::{Content, PNG};
use deck_core::color::Rgb;
use deck_media::edit::{Part, PictureEdit, Shape, render};
use deck_media::levels::Area;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Pixels, Point, TestAppContext, point, px, size};
use image::{Rgba, RgbaImage};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::clipboard::ClipboardPage;
use rizzy_deck::viewer::ViewerView;
use std::path::Path;
use support::*;

const SECRET: Rgba<u8> = Rgba([250, 250, 0, 255]);

/// A picture of 400 x 300 pixels, which has its own size on the stage, with something in the middle that is nobody's
/// business: from 150 to 250, and from 100 to 130.
fn with_secret() -> RgbaImage {
    RgbaImage::from_fn(400, 300, |x, y| {
        match (150..250).contains(&x) && (100..130).contains(&y) {
            true => SECRET,
            false => Rgba([30, 60, 90, 255]),
        }
    })
}

fn encoded(picture: &RgbaImage) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn read(file: &Path) -> RgbaImage {
    image::open(file).unwrap().into_rgba8()
}

fn has_secret(picture: &RgbaImage) -> bool {
    // Also not mixed with something.
    picture
        .pixels()
        .any(|it| it[0] > 60 && it[1] > 60 && it[2] < 80)
}

impl Stage<'_> {
    /// Where a pixel of the picture is in the window. The picture has its own size there, in the middle.
    fn pixel(&mut self, viewer: &Viewer, (x, y): (f32, f32)) -> Point<Pixels> {
        let found = self.act(viewer.1, |window, _| {
            (window.find("stage").bounds(), window.scale_factor())
        });
        let (stage, scale) = found;
        let (width, height) = self.size(viewer).unwrap();
        let place = |at: f32, side: u32| px((at - side as f32 / 2.0) / scale);
        stage.center() + point(place(x, width), place(y, height))
    }

    /// Drags from one pixel of the picture to another one.
    fn draw(&mut self, viewer: &Viewer, from: (f32, f32), to: (f32, f32)) {
        let (from, to) = (self.pixel(viewer, from), self.pixel(viewer, to));
        let by = to - from;
        self.drag(viewer, from, (by.x.into(), by.y.into()));
    }

    fn click_pixel(&mut self, viewer: &Viewer, at: (f32, f32)) {
        self.draw(viewer, at, at);
    }

    fn marks(&mut self, viewer: &Viewer) -> Vec<Shape> {
        let marks = self.edited(viewer).marks.into_iter();
        marks.map(|mark| mark.shape).collect()
    }
}

fn is_near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() <= 1.0 && (a.1 - b.1).abs() <= 1.0
}

#[gpui_kit::test]
fn what_is_drawn_is_in_the_file(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let source = with_secret();
    let file = stage.file("a.png", &encoded(&source));
    let viewer = stage.editor(&file);
    stage.press(&viewer, "a");
    stage.draw(&viewer, (20.0, 20.0), (120.0, 80.0));
    let marks = stage.marks(&viewer);
    let [Shape::Arrow(from, to)] = marks[..] else {
        panic!("{marks:?}");
    };
    assert!(
        is_near(from, (20.0, 20.0)) && is_near(to, (120.0, 80.0)),
        "{from:?} {to:?}"
    );
    assert_eq!(stage.says(&viewer, "chosen").unwrap(), "Arrow");
    // The tool is done, so the next drag moves it.
    stage.draw(&viewer, (70.0, 50.0), (90.0, 70.0));
    let marks = stage.marks(&viewer);
    let [Shape::Arrow(from, _)] = marks[..] else {
        panic!("{marks:?}");
    };
    assert!(is_near(from, (40.0, 40.0)), "{from:?}");
    // One end of it.
    stage.draw(&viewer, (40.0, 40.0), (10.0, 200.0));
    let marks = stage.marks(&viewer);
    let [Shape::Arrow(from, to)] = marks[..] else {
        panic!("{marks:?}");
    };
    assert!(is_near(from, (10.0, 200.0)) && is_near(to, (140.0, 100.0)));

    for (key, title) in [("r", "Rectangle"), ("o", "Ellipse"), ("l", "Line")] {
        stage.press(&viewer, key);
        stage.draw(&viewer, (200.0, 160.0), (260.0, 260.0));
        assert_eq!(stage.says(&viewer, "chosen").unwrap(), title);
    }
    // The pen stays for the next line.
    stage.press(&viewer, "p");
    stage.draw(&viewer, (300.0, 20.0), (340.0, 60.0));
    stage.draw(&viewer, (300.0, 60.0), (340.0, 20.0));
    let marks = stage.marks(&viewer);
    let pens = marks.iter().filter(|it| matches!(it, Shape::Pen(_)));
    assert_eq!((marks.len(), pens.count()), (6, 2));
    let edit = stage.edited(&viewer);
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “a v2.png”");
    let new = read(&stage.path("a v2.png"));
    assert!(new == render(&source, (400, 300), &edit, Part::Result));
    assert_ne!(new, source);
    assert!(read(&file) == source);
    // Each drag was one step.
    for left in (0..6).rev() {
        stage.press(&viewer, mod_key!("z"));
        if left > 0 {
            continue;
        }
        assert_eq!(stage.marks(&viewer).len(), 1);
    }
    for _ in 0..3 {
        stage.press(&viewer, mod_key!("z"));
    }
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
}

#[gpui_kit::test]
fn what_is_covered_is_not_in_the_file(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.png", &encoded(&with_secret()));
    let viewer = stage.editor(&file);
    // The picture is turned first, so the cover goes to other pixels than it is drawn at.
    stage.press(&viewer, "]");
    stage.press(&viewer, "b");
    // From (150, 100) to (250, 130) in the original.
    stage.draw(&viewer, (170.0, 150.0), (200.0, 250.0));
    let edit = stage.edited(&viewer);
    let cover = edit.covers[0].area;
    assert!(
        cover.x.abs_diff(150) <= 1 && cover.y.abs_diff(100) <= 1,
        "{cover:?}"
    );
    assert!(
        cover.width.abs_diff(100) <= 2 && cover.height.abs_diff(30) <= 2,
        "{cover:?}"
    );
    assert_eq!(edit.covers[0].color, Rgb::BLACK);
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “a v2.png”");
    let new = read(&stage.path("a v2.png"));
    assert_eq!(new.dimensions(), (300, 400));
    assert!(!has_secret(&new) && has_secret(&read(&file)));
    // What is known about it is only where it is.
    let doc = stage.doc("a.png").unwrap();
    assert_eq!((doc.versions.len(), doc.draft), (1, None));

    // Another color, from its menu.
    stage.press(&viewer, "v");
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "chosen");
    assert_eq!(menus.items(stage.cx), ["Color", "Duplicate", "Delete"]);
    menus.press(stage.cx, "escape");
    stage.click(&viewer, "White");
    assert_eq!(stage.edited(&viewer).covers[0].color, Rgb::WHITE);
    // It stays in the picture, wherever it is moved.
    stage.draw(&viewer, (185.0, 200.0), (300.0, 395.0));
    let moved = stage.edited(&viewer).covers[0].area;
    assert_eq!((moved.width, moved.height), (cover.width, cover.height));
    assert!(moved.x + moved.width <= 400 && moved.y + moved.height <= 300);
}

#[gpui_kit::test]
fn a_mark_is_changed_with_the_keyboard_and_the_file_is_left_alone(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.png", &encoded(&with_secret()));
    let viewer = stage.editor(&file);
    // Nothing is chosen.
    for key in ["delete", "backspace", mod_key!("d")] {
        stage.press(&viewer, key);
    }
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
    assert!(file.exists() && stage.app.trash.contents().is_empty());

    stage.press(&viewer, "l");
    stage.draw(&viewer, (50.0, 50.0), (150.0, 50.0));
    stage.press(&viewer, "right");
    stage.press(&viewer, "down");
    let ends = |stage: &mut Stage<'_>| match stage.marks(&viewer)[..] {
        [Shape::Line(from, _), ..] => from,
        ref other => panic!("{other:?}"),
    };
    assert!(is_near(ends(&mut stage), (51.0, 51.0)));
    stage.press(&viewer, mod_key!("d"));
    assert_eq!(stage.marks(&viewer).len(), 2);
    stage.press(&viewer, "delete");
    assert_eq!(stage.marks(&viewer).len(), 1);
    // That one is gone, and Delete goes on to no other.
    stage.press(&viewer, "delete");
    assert_eq!(stage.marks(&viewer).len(), 1);
    assert!(file.exists() && stage.app.trash.contents().is_empty());

    // The list, with the keyboard alone.
    stage.press(&viewer, "r");
    stage.draw(&viewer, (200.0, 160.0), (260.0, 260.0));
    stage.press(&viewer, "escape");
    assert!(stage.says(&viewer, "chosen").is_none());
    stage.tab_to(&viewer, "marks");
    stage.press(&viewer, "down");
    assert_eq!(stage.says(&viewer, "chosen").unwrap(), "Rectangle");
    stage.press(&viewer, "down");
    assert_eq!(stage.says(&viewer, "chosen").unwrap(), "Line");
    let menus = Menus(viewer.1);
    let line = ["Duplicate", "Bring to Front", "Send to Back", "Delete"];
    menus.check_keys(stage.cx, &line);
    menus.check(stage.cx, ("mark", 1_usize), &line);
    menus.take(stage.cx, ("mark", 1_usize), "Bring to Front");
    let marks = stage.marks(&viewer);
    assert!(
        matches!(marks[..], [Shape::Rectangle(_), Shape::Line(..)]),
        "{marks:?}"
    );
    // The same on the picture.
    let at = stage.pixel(&viewer, (100.0, 51.0));
    menus.right_click_at(stage.cx, at);
    assert_eq!(menus.items(stage.cx), line);
    menus.choose(stage.cx, "Delete");
    assert!(matches!(stage.marks(&viewer)[..], [Shape::Rectangle(_)]));
    // Beside everything it is about the picture.
    let at = stage.pixel(&viewer, (20.0, 280.0));
    menus.right_click_at(stage.cx, at);
    assert!(menus.items(stage.cx).contains(&"Crop".to_owned()));
    menus.press(stage.cx, "escape");
    // One step back after the other: the tool, what is chosen, and only then the editor.
    stage.click_pixel(&viewer, (230.0, 160.0));
    stage.press(&viewer, "o");
    stage.press(&viewer, "escape");
    stage.click_pixel(&viewer, (230.0, 160.0));
    assert!(stage.says(&viewer, "chosen").is_some());
    stage.press(&viewer, "escape");
    assert!(stage.says(&viewer, "chosen").is_none());
    assert!(viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    stage.press(&viewer, "escape");
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
}

#[gpui_kit::test]
fn a_text_is_typed_and_its_letters_are_no_keys(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.png", &encoded(&with_secret()));
    let viewer = stage.editor(&file);
    stage.press(&viewer, "t");
    stage.click_pixel(&viewer, (200.0, 200.0));
    stage.act(viewer.1, |window, cx| window.input("a big rope", cx));
    stage.read(&viewer);
    let words = |stage: &mut Stage<'_>| match &stage.marks(&viewer)[..] {
        [Shape::Text(words)] => words.clone(),
        other => panic!("{other:?}"),
    };
    let own = words(&mut stage);
    assert_eq!(own.text, "a big rope");
    assert!(is_near(own.center, (200.0, 200.0)), "{own:?}");
    stage.type_into(&viewer, "Size of the letters in pixels", "40");
    assert_eq!(words(&mut stage).height, 40.0);
    stage.click(&viewer, "mark-bold");
    assert_ne!(words(&mut stage).bold, own.bold);
    // Delete in the field is for its letters.
    stage.press(&viewer, "escape");
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, ("mark", 0_usize));
    assert_eq!(menus.items(stage.cx)[0], "Edit Text");
    menus.choose(stage.cx, "Edit Text");
    stage.read(&viewer);
    stage.press(&viewer, "delete");
    assert_eq!(words(&mut stage).text, "");
    stage.press(&viewer, "escape");
    stage.press(&viewer, "delete");
    assert_eq!(stage.marks(&viewer), []);
}

/// Opens the first picture of the history in the editor.
fn edit_copied(stage: &mut Stage<'_>) -> Viewer {
    let (_, page) = stage.app.open_page::<ClipboardPage>(stage.cx);
    stage
        .cx
        .simulate_window_resize(page, size(px(1000.0), px(900.0)));
    stage.act(page, |window, cx| window.click(("entry", 0_usize), cx));
    stage.act(page, |window, cx| window.press(mod_key!("e"), cx));
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);
    let viewer = views(stage.cx).pop().unwrap();
    (stage.cx).simulate_window_resize(viewer.1, size(px(1000.0), px(900.0)));
    stage.until_editing(&viewer);
    viewer
}

#[gpui_kit::test]
fn a_covered_password_is_not_in_the_new_entry(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let engine = stage.app.services.clipboard.engine().unwrap();
    let copied = Content::new().with(PNG, encoded(&with_secret()));
    stage.app.clipboard.copy(copied);
    stage.until("the entry", |_| engine.snapshot().entries.len() == 1);
    let original = engine.snapshot().entries[0].clone();
    assert_eq!(original.kind, Kind::Image);
    let viewer = edit_copied(&mut stage);
    // There is no file that could be replaced or have versions.
    assert!(stage.says(&viewer, "save-version").is_none());
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    let items = menus.items(stage.cx);
    for absent in ["Copy Path", "Show in Folder", "Rename…", "Move to Trash"] {
        assert!(!items.iter().any(|it| it == absent), "{items:?}");
    }
    assert!(
        !items
            .iter()
            .any(|it| it.starts_with("Replace") || it.contains("v2"))
    );
    menus.press(stage.cx, "escape");

    stage.press(&viewer, "b");
    stage.draw(&viewer, (150.0, 100.0), (250.0, 130.0));
    let area = stage.edited(&viewer).covers[0].area;
    assert!(area.width.abs_diff(100) <= 2, "{area:?}");
    stage.press(&viewer, mod_key!("w"));
    stage.until_asked(&viewer, "cancel");
    stage.click(&viewer, "cancel");
    stage.until_closed(&viewer);
    stage.click(&viewer, "copy-edited");
    stage.until_said(&viewer, "The original is still in the clipboard history.");
    stage.until("the new entry", |_| engine.snapshot().entries.len() == 2);
    let new = engine.snapshot().entries[0].clone();
    let new = engine.image(&new).unwrap().unwrap();
    let new = image::load_from_memory(&new).unwrap().into_rgba8();
    assert_eq!(new.dimensions(), (400, 300));
    assert!(!has_secret(&new));
    // Nothing about it is written down.
    let edits = stage.app.services.edits.store();
    assert!(edits.get(Path::new("Copied picture")).unwrap().is_none());

    stage.click(&viewer, "viewer-note-act");
    stage.until_said(&viewer, "The original is removed");
    let left = engine.snapshot();
    assert_eq!(left.entries.len(), 1);
    assert_ne!(left.entries[0].id, original.id);
    // It was copied, so nothing is lost.
    stage.act(viewer.1, |window, cx| window.press(mod_key!("w"), cx));
    stage.until("the end", |cx| views::<ViewerView>(cx).is_empty());
}

#[gpui_kit::test]
fn a_cover_stays_when_the_editor_is_left(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.png", &encoded(&with_secret()));
    let viewer = stage.editor(&file);
    stage.press(&viewer, "b");
    stage.draw(&viewer, (150.0, 100.0), (250.0, 130.0));
    let edit = stage.edited(&viewer);
    stage.press(&viewer, "escape");
    stage.press(&viewer, "escape");
    stage.press(&viewer, "escape");
    stage.until_titled(&viewer, "Edited, not saved");
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), edit);
    // It keeps its place when the picture is cropped.
    stage.press(&viewer, "c");
    stage.type_into(&viewer, "Left edge", "0");
    stage.press(&viewer, "escape");
    stage.press(&viewer, "enter");
    assert_eq!(stage.edited(&viewer).covers, edit.covers);
    let whole = Area {
        x: 0,
        y: 0,
        width: 400,
        height: 300,
    };
    assert_eq!(edit.geometry.area((400, 300)), whole);
}

#[gpui_kit::test]
fn a_shape_is_filled_only_if_the_user_wants_it(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let source = with_secret();
    let file = stage.file("a.png", &encoded(&source));
    let viewer = stage.editor(&file);
    stage.press(&viewer, "l");
    stage.draw(&viewer, (20.0, 280.0), (60.0, 280.0));
    let has = |stage: &mut Stage<'_>, label: &str| {
        stage.act(viewer.1, |window, _| {
            !window.find_all_by_label(label).is_empty()
        })
    };
    let opacity = "Opacity of the fill in percent";
    assert!(!has(&mut stage, "Fill"), "a line has no inside");
    stage.press(&viewer, "r");
    stage.draw(&viewer, (20.0, 20.0), (120.0, 80.0));
    let fill = |stage: &mut Stage<'_>| stage.edited(&viewer).marks.last().unwrap().fill;
    assert_eq!(fill(&mut stage), None);
    assert!(has(&mut stage, "Fill") && !has(&mut stage, opacity));
    // The first color after "No fill", which is all there at first.
    stage.tab_to(&viewer, "mark-fill");
    stage.press(&viewer, "right");
    let full = fill(&mut stage).unwrap();
    assert_eq!(full.opacity, 1.0);
    stage.type_into(&viewer, opacity, "50");
    let half = fill(&mut stage).unwrap();
    assert_eq!((half.color, half.opacity), (full.color, 0.5));
    // Another color is as opaque, and the line has its own.
    stage.tab_to(&viewer, "mark-fill");
    stage.press(&viewer, "right");
    let other = fill(&mut stage).unwrap();
    assert!(other.color != full.color && other.opacity == 0.5);
    stage.press(&viewer, "escape");

    // The next one is like it, but nothing else is filled.
    stage.press(&viewer, "o");
    stage.draw(&viewer, (300.0, 20.0), (380.0, 80.0));
    assert_eq!(fill(&mut stage), Some(other));
    stage.press(&viewer, "a");
    stage.draw(&viewer, (300.0, 200.0), (380.0, 260.0));
    assert_eq!(fill(&mut stage), None);
    // It is taken hold of by what is in it.
    stage.click_pixel(&viewer, (340.0, 50.0));
    assert_eq!(stage.says(&viewer, "chosen").unwrap(), "Ellipse");
    let edit = stage.edited(&viewer);
    let new = render(&source, (400, 300), &edit, Part::Result);
    let [r, g, b, _] = new.get_pixel(340, 50).0;
    let mixed = |own: u8, below: u8| u32::from(own).midpoint(below.into()) as u8;
    let wanted = [
        mixed(other.color.r, 30),
        mixed(other.color.g, 60),
        mixed(other.color.b, 90),
    ];
    let is_near = [r, g, b]
        .iter()
        .zip(wanted)
        .all(|(a, b)| a.abs_diff(b) <= 2);
    assert!(is_near, "{:?} {wanted:?}", [r, g, b]);
    // And back to nothing.
    stage.tab_to(&viewer, "mark-fill");
    stage.press(&viewer, "home");
    let marks = stage.edited(&viewer).marks;
    assert_eq!(marks[2].fill, None);
    assert_eq!(marks[1].fill, Some(other));
}
