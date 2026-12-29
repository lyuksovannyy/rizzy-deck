//! Editing pictures in the viewer, with files and a trash of the test.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/viewer.rs"]
mod support;

use deck_media::edit::{Geometry, PictureEdit};
use deck_media::levels::Area;
use deck_media::store::real_path;
use deck_media::{EditDoc, Turn};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AppContext as _, MouseButton, Pixels, Point, TestAppContext, point, px, size};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::viewer::ViewerView;
use std::path::{Path, PathBuf};
use support::*;

impl Stage<'_> {
    /// One picture in a window with room for everything.
    fn editor(&mut self, file: &Path) -> Viewer {
        let viewer = self.open(&[file.to_owned()]);
        (self.cx).simulate_window_resize(viewer.1, size(px(1000.0), px(900.0)));
        self.until_known(&viewer);
        self.edit(&viewer);
        viewer
    }

    fn until_known(&mut self, viewer: &Viewer) {
        // Until somebody has looked whether there is something to know about the file.
        self.wait(SECOND / 10);
        std::thread::sleep(SECOND / 50);
        self.read(viewer);
    }

    fn edit(&mut self, viewer: &Viewer) {
        self.act(viewer.1, |window, cx| window.press("e", cx));
        self.until_editing(viewer);
    }

    fn until_editing(&mut self, viewer: &Viewer) {
        let view = viewer.0.clone();
        self.until("the editor", |cx| {
            view.read_with(cx, |view, _| view.is_editing())
        });
        self.act(viewer.1, |_, _| {});
        self.read(viewer);
        self.act(viewer.1, |_, _| {});
    }

    /// Waits for a question with this button.
    fn until_asked(&mut self, viewer: &Viewer, button: &'static str) {
        let window = viewer.1;
        self.until("the question", |cx| {
            let found = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(button).is_some()
            });
            found.unwrap()
        });
    }

    fn edited(&mut self, viewer: &Viewer) -> PictureEdit {
        let edit = viewer.0.read_with(self.cx, |view, _| view.edit());
        edit.expect("something is edited")
    }

    fn until_titled(&mut self, viewer: &Viewer, words: &str) {
        let view = viewer.0.clone();
        self.until(words, |cx| {
            let title = view.read_with(cx, |view, _| view.title());
            title.is_some_and(|title| title.contains(words))
        });
    }

    fn doc(&self, name: &str) -> Option<EditDoc> {
        let file = real_path(&self.path(name)).unwrap();
        self.app.services.edits.store().get(&file).unwrap()
    }

    fn size_of(&self, name: &str) -> (u32, u32) {
        image::image_dimensions(self.path(name)).unwrap()
    }

    /// Whether it can be pressed.
    fn is_on(&mut self, viewer: &Viewer, id: &'static str) -> bool {
        self.act(viewer.1, |window, _| {
            window.find(id).disabled() != Some(true)
        })
    }

    fn drag(&mut self, viewer: &Viewer, from: Point<Pixels>, by: (f32, f32)) {
        for share in [0.0, 0.5, 1.0] {
            let at = from + point(px(by.0 * share), px(by.1 * share));
            self.act(viewer.1, |window, cx| {
                if share == 0.0 {
                    window.pointer_move(at, None, cx);
                    window.pointer_down(at, MouseButton::Left, cx);
                } else {
                    window.pointer_move(at, Some(MouseButton::Left), cx);
                }
            });
        }
        let at = from + point(px(by.0), px(by.1));
        self.act(viewer.1, |window, cx| {
            window.pointer_up(at, MouseButton::Left, cx);
        });
        self.read(viewer);
    }

    fn type_into(&mut self, viewer: &Viewer, label: &str, text: &str) {
        self.act(viewer.1, |window, cx| {
            let fields = window.find_all_by_label(label);
            let at = fields[0].bounds().center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
            window.press(mod_key!("a"), cx);
            window.input(text, cx);
        });
        self.read(viewer);
    }
}

fn turned() -> PictureEdit {
    PictureEdit {
        geometry: Geometry {
            turn: Turn::quarters(1),
            ..Geometry::default()
        },
        ..PictureEdit::default()
    }
}

#[gpui_kit::test]
fn a_version_is_saved_with_the_keyboard_and_edited_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 100)]);
    let before = std::fs::read(&files[0]).unwrap();
    let viewer = stage.editor(&files[0]);
    assert_eq!(stage.says(&viewer, "save-version").unwrap(), "Save as v2");
    assert!(!stage.is_on(&viewer, "save-version"), "nothing is changed");
    stage.press(&viewer, "]");
    assert_eq!(stage.edited(&viewer), turned());
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    assert_eq!(stage.says(&viewer, "edited-size").unwrap(), "300 × 400");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “a v2.png”");
    assert_eq!(stage.names(), ["a v2.png", "a.png", "b.png"]);
    assert_eq!(stage.size_of("a v2.png"), (300, 400));
    assert_eq!(std::fs::read(&files[0]).unwrap(), before);
    assert_eq!(stage.says(&viewer, "save-version").unwrap(), "Save as v3");
    assert!(!stage.is_on(&viewer, "save-version"));

    // Back at the version, whose changes go on from the original.
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "a v2.png");
    stage.until_titled(&viewer, "a v2.png – a version of a.png");
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
    stage.click(&viewer, "flip");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “a v3.png”");
    let doc = stage.doc("a.png").unwrap();
    assert_eq!((doc.versions.len(), doc.base), (2, Some(3)));
    assert!(doc.draft.is_none());
    assert!(stage.app.trash.contents().is_empty());
}

#[gpui_kit::test]
fn what_is_not_saved_is_there_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let before = std::fs::read(&files[0]).unwrap();
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    // It is shown as it is, and nobody is asked.
    stage.press(&viewer, "escape");
    assert!(!stage.has_dialog(&viewer));
    stage.until_titled(&viewer, "a.png – Edited, not saved");
    assert_eq!(stage.size(&viewer), Some((400, 300)));
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
    // Closed at once after a change.
    stage.click(&viewer, "flip");
    let edit = stage.edited(&viewer);
    stage.press(&viewer, mod_key!("w"));
    let edits = stage.app.services.edits.clone();
    let file = real_path(&files[0]).unwrap();
    stage.until("the draft", |_| {
        let doc = edits.store().get(&file).unwrap();
        doc.unwrap().draft == Some(deck_media::FileEdit::Picture(edit))
    });
    let viewer = stage.editor(&files[0]);
    assert_eq!(stage.edited(&viewer), edit);
    // Back at the start there is nothing to keep.
    stage.click(&viewer, "flip");
    stage.press(&viewer, "[");
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
    stage.wait(SECOND);
    stage.until("no draft", |_| edits.store().get(&file).unwrap().is_none());
    assert_eq!(std::fs::read(&files[0]).unwrap(), before);
    assert_eq!(stage.names(), ["a.png"]);
}

#[gpui_kit::test]
fn a_draft_for_other_pixels_is_asked_about(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    stage.press(&viewer, "escape");
    stage.until_titled(&viewer, "not saved");
    std::fs::write(&files[0], png(500, 300)).unwrap();
    stage.act(viewer.1, |window, cx| window.press("e", cx));
    stage.until_asked(&viewer, "save-first");
    stage.click(&viewer, "save-first");
    stage.until_editing(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
    assert_eq!(stage.size(&viewer), Some((300, 500)));
}

#[gpui_kit::test]
fn a_file_is_replaced_and_comes_back(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let before = std::fs::read(&files[0]).unwrap();
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “a.png”");
    stage.until_said(&viewer, "Replaced “a.png”. The old file is in the trash.");
    stage.read(&viewer);
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    assert_eq!(stage.size_of("a.png"), (300, 400));
    assert_eq!(stage.names(), ["a.png"]);
    assert_eq!(stage.app.trash.contents(), std::slice::from_ref(&before));
    stage.press(&viewer, mod_key!("z"));
    stage.until_said(&viewer, "The old “a.png” is back");
    assert_eq!(std::fs::read(&files[0]).unwrap(), before);
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((400, 300)));
    // And so is what was changed.
    stage.until_titled(&viewer, "not saved");
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
}

#[gpui_kit::test]
fn a_file_that_somebody_else_has_changed_is_asked_about(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    let theirs = png(77, 300);
    std::fs::write(&files[0], &theirs).unwrap();
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “a.png”");
    stage.until_asked(&viewer, "ok");
    assert_eq!(std::fs::read(&files[0]).unwrap(), theirs);
    stage.click(&viewer, "ok");
    stage.until_said(&viewer, "Replaced “a.png”");
    assert_eq!(stage.size_of("a.png"), (300, 400));
    assert_eq!(stage.app.trash.contents(), std::slice::from_ref(&theirs));
    // The new one is changed as well before the old one is wanted back.
    let theirs = png(78, 300);
    std::fs::write(&files[0], &theirs).unwrap();
    stage.until_closed(&viewer);
    stage.press(&viewer, mod_key!("z"));
    stage.until_asked(&viewer, "ok");
    assert_eq!(std::fs::read(&files[0]).unwrap(), theirs);
    stage.click(&viewer, "ok");
    stage.until_said(&viewer, "is back");
    assert!(stage.app.trash.contents().contains(&theirs));
}

#[gpui_kit::test]
fn without_a_trash_nothing_is_replaced_unasked(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let before = std::fs::read(&files[0]).unwrap();
    stage.app.trash.set_missing(true);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “a.png”");
    stage.until_asked(&viewer, "ok");
    assert_eq!(std::fs::read(&files[0]).unwrap(), before);
    assert_eq!(stage.names(), ["a.png"]);
    stage.click(&viewer, "ok");
    stage.until_said(&viewer, "Replaced “a.png”.");
    assert_eq!(stage.says(&viewer, "viewer-undo"), None);
    assert_eq!(stage.size_of("a.png"), (300, 400));
}

#[gpui_kit::test]
fn nothing_happens_to_the_file_while_it_is_edited(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 100)]);
    let viewer = stage.editor(&files[0]);
    let keys = ["delete", "f2", "pagedown", "right", "end", "space"];
    for key in keys {
        stage.press(&viewer, key);
    }
    stage.press(&viewer, "c");
    assert!(viewer.0.read_with(stage.cx, |view, _| view.is_cropping()));
    for key in keys {
        stage.press(&viewer, key);
    }
    // Undo is about the picture, also when there is nothing to undo.
    stage.press(&viewer, mod_key!("z"));
    // In a field it is about the text.
    stage.type_into(&viewer, "Width of the crop", "200");
    stage.press(&viewer, "delete");
    assert!(!stage.has_dialog(&viewer));
    assert!(viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    assert_eq!(stage.at(&viewer).0, "a.png");
    assert_eq!(stage.names(), ["a.png", "b.png"]);
    assert!(stage.app.trash.contents().is_empty());
}

#[gpui_kit::test]
fn a_crop_is_dragged_typed_applied_and_cancelled(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    let area = |stage: &mut Stage<'_>| stage.edited(&viewer).geometry.area((400, 300));
    stage.press(&viewer, "c");
    let crop = stage.act(viewer.1, |window, _| window.find("crop").bounds());
    // A pixel of the window has several of the screen.
    let one = f32::from(crop.size.width) / 400.0;
    assert!((f32::from(crop.size.height) - 300.0 * one).abs() < 2.0);
    stage.drag(&viewer, crop.bottom_right(), (-100.0 * one, -60.0 * one));
    let first = area(&mut stage);
    assert_eq!((first.width, first.height), (300, 240));
    // From the middle all of it moves.
    stage.drag(&viewer, crop.center(), (30.0 * one, 45.0 * one));
    let moved = area(&mut stage);
    assert_eq!((moved.x, moved.y, moved.width), (30, 45, 300));
    // Each drag is one step.
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(area(&mut stage), first);
    stage.press(&viewer, mod_key!("shift-z"));
    assert_eq!(area(&mut stage), moved);
    stage.type_into(&viewer, "Width of the crop", "120");
    assert_eq!(area(&mut stage).width, 120);
    // The first Escape is for the field.
    stage.press(&viewer, "escape");
    assert!(viewer.0.read_with(stage.cx, |view, _| view.is_cropping()));
    stage.press(&viewer, "enter");
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_cropping()));
    assert_eq!(stage.size(&viewer), Some((120, 240)));
    // Choosing it was one step.
    stage.press(&viewer, "c");
    stage.click(&viewer, "flip");
    stage.press(&viewer, "escape");
    assert_eq!(area(&mut stage).width, 120);
    assert!(!stage.edited(&viewer).geometry.is_flipped);
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
}

#[gpui_kit::test]
fn light_and_size_are_changed(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    let slider = |stage: &mut Stage<'_>| {
        stage.act(viewer.1, |window, _| {
            window.find_all_by_label("Brightness")[0].bounds()
        })
    };
    let bounds = slider(&mut stage);
    stage.drag(&viewer, bounds.center(), (40.0, 0.0));
    let bright = stage.edited(&viewer).look.brightness;
    assert!(bright > 0.1, "{bright}");
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.edited(&viewer), PictureEdit::default(), "one step");
    stage.press(&viewer, mod_key!("y"));
    stage.act(viewer.1, |window, cx| window.click("reset-brightness", cx));
    assert_eq!(stage.edited(&viewer), PictureEdit::default());

    stage.type_into(&viewer, "Width", "200");
    assert_eq!(stage.edited(&viewer).geometry.size((400, 300)), (200, 150));
    stage.click(&viewer, "lock-size");
    stage.type_into(&viewer, "Height", "100");
    assert_eq!(stage.edited(&viewer).geometry.size((400, 300)), (200, 100));
    assert_eq!(stage.says(&viewer, "size-advice"), None);
    stage.type_into(&viewer, "Percent", "200");
    assert_eq!(stage.size(&viewer), Some((800, 600)));
    let advice = stage.says(&viewer, "size-advice").unwrap();
    assert!(advice.contains("won't get sharper"), "{advice}");
    stage.click(&viewer, "reset-size");
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
}

#[gpui_kit::test]
fn a_copy_goes_where_the_user_wants_it(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("other.png", 50)]);
    let other = std::fs::read(&files[1]).unwrap();
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    let save_as = |stage: &mut Stage<'_>, file: Option<PathBuf>| {
        stage.press(&viewer, mod_key!("shift-s"));
        assert!(stage.has_dialog(&viewer));
        stage.click(&viewer, "ok");
        stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
        stage.cx.simulate_new_path_selection(|_| file.clone());
        stage.until_closed(&viewer);
    };
    save_as(&mut stage, None);
    assert_eq!(stage.names(), ["a.png", "other.png"]);
    // Without an ending it gets one.
    let wanted = stage.path("lake");
    save_as(&mut stage, Some(wanted));
    stage.until_said(&viewer, "Saved “lake.png”");
    assert_eq!(stage.size_of("lake.png"), (300, 400));
    // Another file goes to the trash first, and comes back while the editor is open.
    save_as(&mut stage, Some(files[1].clone()));
    stage.until_said(&viewer, "Replaced “other.png”");
    assert_eq!(stage.app.trash.contents(), std::slice::from_ref(&other));
    stage.click(&viewer, "viewer-undo");
    stage.until_said(&viewer, "The old “other.png” is back");
    assert_eq!(std::fs::read(&files[1]).unwrap(), other);
    assert_eq!(stage.edited(&viewer), turned());
    // Onto the file itself is saving in place.
    save_as(&mut stage, Some(files[0].clone()));
    stage.until_said(&viewer, "Replaced “a.png”");
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    assert_eq!(stage.size_of("a.png"), (300, 400));
    assert_eq!(stage.app.trash.contents().len(), 1);
}

#[gpui_kit::test]
fn the_edited_picture_is_copied(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    stage.press(&viewer, mod_key!("c"));
    assert_eq!(stage.copied(), (300, 400));
}

#[gpui_kit::test]
fn a_turn_while_looking_is_the_first_change(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.open(&files);
    stage.press(&viewer, "]");
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.size(&viewer), Some((400, 300)));
    stage.press(&viewer, "escape");
    assert_eq!(stage.size(&viewer), Some((400, 300)));
}

#[gpui_kit::test]
fn the_menu_has_what_the_keys_and_buttons_do(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    let menus = Menus(viewer.1);
    let expected = |crop: &[&str]| {
        let mut all = vec!["Undo", "Redo"];
        all.extend(crop);
        all.extend(["Turn Left", "Turn Right", "Flip"]);
        all.extend(["Copy", "Copy Path", "Show in Folder"]);
        all.extend(["Fit", "100 %", "Full Screen"]);
        all.extend(["Save as v2", "Save as…", "Replace “a.png”"]);
        all.push("Back to the File");
        all.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    menus.right_click(stage.cx, "stage");
    assert_eq!(menus.items(stage.cx), expected(&["Crop"]));
    menus.press(stage.cx, "escape");
    menus.press(stage.cx, "shift-f10");
    menus.choose(stage.cx, "Crop");
    menus.right_click(stage.cx, "stage");
    assert_eq!(
        menus.items(stage.cx),
        expected(&["Apply Crop", "Cancel Crop"])
    );
    menus.choose(stage.cx, "Cancel Crop");
    menus.take(stage.cx, "stage", "Back to the File");
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
}

#[gpui_kit::test]
fn the_versions_are_gone_through(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    assert_eq!(stage.says(&viewer, "show-versions"), None);
    for (key, version) in [("]", "v2"), ("]", "v3")] {
        stage.press(&viewer, key);
        stage.press(&viewer, mod_key!("s"));
        stage.until_said(&viewer, &format!("Saved “a {version}.png”"));
    }
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "a v3.png");
    stage.until_titled(&viewer, "a version of");
    stage.click(&viewer, "show-versions");
    let titles = |stage: &mut Stage<'_>| -> Vec<String> {
        (0..4)
            .filter_map(|at| {
                stage.act(viewer.1, |window, _| {
                    let found = window.try_find(("version", at as usize))?;
                    found.label().map(str::to_owned)
                })
            })
            .collect()
    };
    assert_eq!(titles(&mut stage), ["v3", "v2", "Original"]);
    // Its keys show what they go to.
    stage.press(&viewer, "down");
    stage.until_named(&viewer, "a v2.png");
    stage.press(&viewer, "end");
    stage.until_named(&viewer, "a.png");
    stage.until_titled(&viewer, "a.png");
    let menus = Menus(viewer.1);
    menus.check(
        stage.cx,
        ("version", 2_usize),
        &["Edit", "Show in Folder", "Move to Trash"],
    );
    let of_version = ["Edit This Version", "Show in Folder", "Move to Trash"];
    menus.check(stage.cx, ("version", 1_usize), &of_version);
    stage.until_named(&viewer, "a v2.png");
    menus.check_keys(stage.cx, &of_version);
    // Its changes, over the original.
    menus.take(stage.cx, ("version", 0_usize), "Edit This Version");
    stage.until_editing(&viewer);
    assert_eq!(stage.edited(&viewer).geometry.turn, Turn::quarters(2));
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "a v3.png");
    stage.until_known(&viewer);
    stage.click(&viewer, "show-versions");
    menus.take(stage.cx, ("version", 0_usize), "Move to Trash");
    stage.until("the trash", |_| !stage_has(&files[0], "a v3.png"));
    assert_eq!(stage.app.trash.contents().len(), 1);
    // The number is not given again.
    stage.until_known(&viewer);
    let view: gpui_kit::Entity<ViewerView> = viewer.0.clone();
    stage.until("another file", |cx| {
        view.read_with(cx, |view, _| view.file().is_some() && !view.is_reading())
    });
    let doc = stage.doc("a.png").unwrap();
    assert_eq!(doc.next_version, 4);
}

fn stage_has(beside: &Path, name: &str) -> bool {
    beside.with_file_name(name).exists()
}

#[gpui_kit::test]
fn other_changes_that_were_not_saved_are_one_step_back(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved");
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "a v2.png");
    // Something else about the original.
    stage.press(&viewer, "end");
    stage.until_named(&viewer, "a.png");
    stage.until_known(&viewer);
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), PictureEdit::default());
    stage.click(&viewer, "flip");
    let flipped = stage.edited(&viewer);
    stage.press(&viewer, "escape");
    stage.until_titled(&viewer, "not saved");
    stage.press(&viewer, "home");
    stage.until_named(&viewer, "a v2.png");
    stage.until_titled(&viewer, "a version of");
    stage.edit(&viewer);
    assert_eq!(stage.edited(&viewer), turned());
    stage.until_said(&viewer, "Undo brings them back");
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.edited(&viewer), flipped);
}

#[gpui_kit::test]
fn what_cannot_be_edited_says_why(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let gif = stage.file("moves.gif", &gif(&[50, 50]));
    let viewer = stage.open(&[gif]);
    assert_eq!(stage.says(&viewer, "edit-picture"), None);
    stage.press(&viewer, "e");
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));

    let folder = stage.folder.path().join("recordings/2026-12-26 13-52-51");
    std::fs::create_dir_all(&folder).unwrap();
    let file: PathBuf = folder.join("stream.png");
    std::fs::write(&file, png(100, 100)).unwrap();
    manifest(&folder, "stream.png");
    let viewer = stage.open(&[file]);
    stage.until_known(&viewer);
    assert!(!stage.is_on(&viewer, "edit-picture"));
    stage.press(&viewer, "e");
    stage.until_said(&viewer, "This file belongs to a recording.");

    // What a newer version knows about a file is left as it is.
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    stage.press(&viewer, "escape");
    stage.until_titled(&viewer, "not saved");
    let place = find(stage.folder.path(), "media/edits");
    let doc = place.read_dir().unwrap().next().unwrap().unwrap().path();
    let text = std::fs::read_to_string(&doc).unwrap();
    let newer = text.replace("\"schema\": 1", "\"schema\": 2");
    assert_ne!(text, newer);
    std::fs::write(&doc, &newer).unwrap();
    stage.act(viewer.1, |window, cx| window.press("e", cx));
    stage.until_said(&viewer, "A newer version of the app");
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), newer);
}

/// The folder with this end somewhere below.
fn find(folder: &Path, end: &str) -> PathBuf {
    let mut all = vec![folder.to_owned()];
    while let Some(folder) = all.pop() {
        if folder.ends_with(end) {
            return folder;
        }
        let inside = folder.read_dir().unwrap().map(|it| it.unwrap().path());
        all.extend(inside.filter(|it| it.is_dir()));
    }
    panic!("{end} is not there");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_read_only_folder_offers_another_place(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let folder = stage.folder.path().join("pictures");
    let permit = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&folder, mode).unwrap();
    };
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    permit(0o555);
    if std::fs::write(folder.join("x"), "").is_ok() {
        // Root may do everything.
        return permit(0o755);
    }
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "This folder is read-only.");
    stage.click(&viewer, "viewer-note-act");
    assert!(stage.has_dialog(&viewer));
    permit(0o755);
    assert_eq!(stage.names(), ["a.png"]);
    assert_eq!(stage.edited(&viewer), turned());
}

#[gpui_kit::test]
fn a_picture_is_edited_in_one_window(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 100)]);
    let first = stage.editor(&files[0]);
    let second = stage.open(&files);
    stage.act(second.1, |window, cx| window.press("e", cx));
    stage.until_said(&second, "being edited in another window");
    assert!(!second.0.read_with(stage.cx, |view, _| view.is_editing()));
    stage.press(&first, "escape");
    stage.edit(&second);
}

#[gpui_kit::test]
fn a_straightened_picture_gets_its_corners_back(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "c");
    stage.act(viewer.1, |window, cx| window.click(("shape", 2_usize), cx));
    let square = Area {
        x: 50,
        y: 0,
        width: 300,
        height: 300,
    };
    assert_eq!(stage.edited(&viewer).geometry.crop, Some(square));
    let slider = stage.act(viewer.1, |window, _| {
        window.find_all_by_label("Straighten")[0].bounds()
    });
    stage.drag(&viewer, slider.center(), (50.0, 0.0));
    let straightened = stage.edited(&viewer).geometry;
    assert!(straightened.straighten > 5.0);
    assert!(straightened.crop.unwrap().width < 300);
    stage.act(viewer.1, |window, cx| window.click("reset-straighten", cx));
    assert_eq!(stage.edited(&viewer).geometry.crop, Some(square));
}

/// What a camera writes that knows where it is, and nothing else.
fn somewhere() -> Vec<u8> {
    let mut block = b"II*\0\x08\0\0\0".to_vec();
    // One entry, which leads to the place.
    block.extend([1, 0, 0x25, 0x88, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
    // North.
    block.extend([1, 0, 1, 0, 2, 0, 2, 0, 0, 0, b'N', 0, 0, 0, 0, 0, 0, 0]);
    block
}

#[gpui_kit::test]
fn what_becomes_of_the_place_is_always_said(cx: &mut TestAppContext) {
    use image::ImageEncoder as _;
    let mut stage = Stage::new(cx);
    let mut data = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut data);
    encoder.set_exif_metadata(somewhere()).unwrap();
    let pixels = image::RgbImage::new(64, 48);
    encoder
        .write_image(&pixels, 64, 48, image::ExtendedColorType::Rgb8)
        .unwrap();
    let file = stage.file("a.jpeg", &data);
    let viewer = stage.editor(&file);
    let advice = stage.says(&viewer, "edit-advice").unwrap();
    assert_eq!(advice, "This photo says where it was taken. That is kept.");
    stage.press(&viewer, "]");
    stage.press(&viewer, mod_key!("s"));
    // The ending stays as it was.
    stage.until_said(&viewer, "Saved “a v2.jpeg”");
    let has_place = |name: &str, stage: &Stage<'_>| {
        let original = deck_media::write::Original::open(&stage.path(name)).unwrap();
        original.notes.has_location()
    };
    assert!(has_place("a v2.jpeg", &stage));
    stage.press(&viewer, mod_key!("shift-s"));
    let advice = stage.says(&viewer, "save-advice").unwrap();
    assert_eq!(
        advice,
        "This photo says where it was taken. That is removed."
    );
    stage.click(&viewer, "ok");
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    let copy = stage.path("copy.jpg");
    stage.cx.simulate_new_path_selection(|_| Some(copy.clone()));
    stage.until_said(&viewer, "Saved “copy.jpg”");
    assert!(!has_place("copy.jpg", &stage));
}

#[gpui_kit::test]
fn a_picture_whose_file_is_gone_can_still_be_saved(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 100)]);
    let viewer = stage.editor(&files[0]);
    stage.press(&viewer, "]");
    std::fs::remove_file(&files[0]).unwrap();
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Not saved.");
    assert_eq!(stage.edited(&viewer), turned());
    stage.press(&viewer, mod_key!("shift-s"));
    stage.click(&viewer, "ok");
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    // Where it was.
    stage
        .cx
        .simulate_new_path_selection(|_| Some(files[0].clone()));
    stage.until_said(&viewer, "Saved “a.png”");
    assert_eq!(stage.size_of("a.png"), (300, 400));
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_folder_behind_a_link_has_versions_as_well(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.pictures(&[("a.png", 400), ("b.png", 100)]);
    let link = stage.folder.path().join("link");
    std::os::unix::fs::symlink(stage.folder.path().join("pictures"), &link).unwrap();
    let viewer = stage.editor(&link.join("a.png"));
    stage.press(&viewer, "]");
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “a.png”");
    stage.until_said(&viewer, "Replaced “a.png”");
    stage.read(&viewer);
    assert_eq!(stage.at(&viewer), ("a.png".into(), 1, 2));
    assert_eq!(stage.size(&viewer), Some((300, 400)));
}

#[gpui_kit::test]
fn a_format_that_is_not_written_becomes_another_one(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let photo = stage.file("a.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    let viewer = stage.editor(&photo);
    let advice = stage.says(&viewer, "edit-advice").unwrap();
    assert!(
        advice.contains("HEIC can't be written. Versions are"),
        "{advice}"
    );
    stage.press(&viewer, "]");
    let menus = Menus(viewer.1);
    // It cannot be replaced, and choosing that does nothing.
    menus.right_click(stage.cx, "stage");
    menus.choose(stage.cx, "Replace “a.heic”");
    menus.press(stage.cx, "escape");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "HEIC can't be written. Saved as");
    let names = stage.names();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("a v2.") && names[1] == "a.heic");
}
