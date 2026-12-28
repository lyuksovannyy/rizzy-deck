//! Files in the viewer: into the trash and back, other names, and those that belong to a recording. The trash is a
//! folder of the test.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/viewer.rs"]
mod support;

use deck_media::store::real_path;
use deck_media::{ContentId, EditDoc, FileVersion};
use deck_recorder::takes::fake::FakeFile;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Focusable as _, TestAppContext, px, size};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page;
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::services::Request;
use std::path::PathBuf;
use std::time::Duration;
use support::*;

impl Stage<'_> {
    fn names(&self) -> Vec<String> {
        let files = self.folder.path().join("pictures").read_dir().unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    fn until_named(&mut self, viewer: &Viewer, name: &str) {
        let view = viewer.0.clone();
        self.until(name, |cx| {
            view.read_with(cx, |view, _| {
                let now = view.file().and_then(|file| file.file_name());
                now.map_or(name.is_empty(), |now| now == name)
            })
        });
        self.read(viewer);
    }

    fn until_said(&mut self, viewer: &Viewer, words: &str) {
        for _ in 0..500 {
            let said = self.says(viewer, "viewer-note");
            if said.as_ref().is_some_and(|said| said.contains(words)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            self.cx.run_until_parked();
        }
        panic!("{words}: {:?}", self.says(viewer, "viewer-note"));
    }

    /// Waits until a dialog is not even fading any more.
    fn until_closed(&mut self, viewer: &Viewer) {
        assert!(!self.has_dialog(viewer));
        let window = viewer.1;
        self.until("the end of the dialog", |cx| {
            let gone = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("ok").is_none()
            });
            gone.unwrap()
        });
    }

    fn has_dialog(&mut self, viewer: &Viewer) -> bool {
        self.act(viewer.1, |window, cx| window.has_active_dialog(cx))
    }
}

#[gpui_kit::test]
fn a_file_goes_to_the_trash_and_comes_back(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200), ("c.png", 300)]);
    let before = std::fs::read(&files[1]).unwrap();
    let viewer = stage.open(&files[1..2]);
    // A key that is held deletes nothing.
    stage.act(viewer.1, |window, cx| {
        let mut press = gpui_kit::KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse("delete").unwrap(),
            is_held: true,
            prefer_character_input: false,
        };
        window.dispatch_event(gpui_kit::PlatformInput::KeyDown(press.clone()), cx);
        press.is_held = false;
        window.dispatch_event(gpui_kit::PlatformInput::KeyDown(press.clone()), cx);
        press.is_held = true;
        window.dispatch_event(gpui_kit::PlatformInput::KeyDown(press), cx);
    });
    stage.until_named(&viewer, "c.png");
    stage.until_said(&viewer, "Moved “b.png” to the trash");
    assert_eq!(stage.at(&viewer), ("c.png".into(), 2, 2));
    assert_eq!(stage.names(), ["a.png", "c.png"]);
    assert_eq!(stage.app.trash.contents(), std::slice::from_ref(&before));
    stage.click(&viewer, "viewer-undo");
    stage.until_named(&viewer, "b.png");
    assert_eq!(stage.at(&viewer), ("b.png".into(), 2, 3));
    assert_eq!(std::fs::read(&files[1]).unwrap(), before);
    assert_eq!(stage.size(&viewer), Some((200, 300)));

    // One after the other, until nothing is left, and all the way back.
    for name in ["c.png", "a.png", ""] {
        stage.press(&viewer, "delete");
        stage.until_named(&viewer, name);
    }
    assert!(stage.names().is_empty());
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(state.starts_with("Open a picture"), "{state}");
    stage.wait(SECOND * 60);
    for name in ["a.png", "c.png", "b.png"] {
        stage.press(&viewer, mod_key!("z"));
        stage.until_named(&viewer, name);
    }
    assert_eq!(stage.names(), ["a.png", "b.png", "c.png"]);
    assert_eq!(stage.at(&viewer).2, 3);
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.at(&viewer).0, "b.png");
}

#[gpui_kit::test]
fn a_way_back_that_is_closed_says_so(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    let viewer = stage.open(&files[..1]);
    stage.press(&viewer, "delete");
    stage.until_named(&viewer, "b.png");
    std::fs::write(&files[0], "somebody else's").unwrap();
    stage.press(&viewer, mod_key!("z"));
    stage.until_said(&viewer, "still in the trash");
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"somebody else's");
    std::fs::remove_file(&files[0]).unwrap();
    stage.press(&viewer, mod_key!("z"));
    stage.until_named(&viewer, "a.png");
    stage.press(&viewer, "delete");
    stage.until_named(&viewer, "b.png");
    std::fs::remove_dir_all(stage.folder.path().join("trash")).unwrap();
    stage.press(&viewer, mod_key!("z"));
    stage.until_said(&viewer, "not in the trash any more");
}

/// Asks for a file to be deleted where there is no trash, and answers.
fn delete_without_trash(cx: &mut TestAppContext, button: &'static str, name: &str, left: &[&str]) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    stage.app.trash.set_missing(true);
    let viewer = stage.open(&files[..1]);
    stage.press(&viewer, "delete");
    let window = viewer.1;
    stage.until("the question", |cx| {
        let has_dialog = cx.update_window(window, |_, window, cx| window.has_active_dialog(cx));
        has_dialog.unwrap()
    });
    assert_eq!(stage.names().len(), 2);
    stage.click(&viewer, button);
    stage.until_named(&viewer, name);
    assert_eq!(stage.names(), left);
    // There is no way back.
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.names(), left);
}

#[gpui_kit::test]
fn without_a_trash_nothing_goes_without_a_word(cx: &mut TestAppContext) {
    delete_without_trash(cx, "cancel", "a.png", &["a.png", "b.png"]);
}

#[gpui_kit::test]
fn without_a_trash_a_file_goes_for_good(cx: &mut TestAppContext) {
    delete_without_trash(cx, "ok", "b.png", &["b.png"]);
}

#[gpui_kit::test]
fn a_film_is_let_go_of_before_it_is_deleted(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let film = stage.media("a.mp4", FakeFile::video(640, 360));
    let files = stage.pictures(&[("b.png", 200)]);
    let viewer = stage.open(&[film]);
    stage.player(&viewer);
    stage.press(&viewer, "delete");
    stage.until_named(&viewer, "b.png");
    assert!(
        viewer
            .0
            .read_with(stage.cx, |view, _| view.player().is_none())
    );
    drop(files);
    stage.press(&viewer, mod_key!("z"));
    stage.until_named(&viewer, "a.mp4");
    stage.player(&viewer);
}

#[gpui_kit::test]
fn a_file_gets_another_name(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    let viewer = stage.open(&files[..1]);
    let rename = |stage: &mut Stage<'_>, name: &str| {
        stage.press(&viewer, "f2");
        assert!(stage.has_dialog(&viewer));
        // These are for the field.
        stage.act(viewer.1, |window, cx| {
            window.press(mod_key!("a"), cx);
            window.input(name, cx);
            window.press("delete", cx);
        });
        stage.click(&viewer, "ok");
        stage.until_closed(&viewer);
    };
    rename(&mut stage, "b");
    stage.until_said(&viewer, "There is a file with this name already");
    assert_eq!(stage.names(), ["a.png", "b.png"]);
    rename(&mut stage, "c");
    stage.until_named(&viewer, "c.png");
    assert_eq!(stage.names(), ["b.png", "c.png"]);
    assert_eq!(stage.at(&viewer), ("c.png".into(), 2, 2));
    assert_eq!(stage.size(&viewer), Some((100, 300)));
    let recent = stage.app.services.recent.list();
    assert_eq!(recent[0].path, stage.path("c.png"));
    assert_eq!(recent.len(), 1);
    stage.press(&viewer, "pageup");
    assert_eq!(stage.at(&viewer).0, "b.png");
    let focus = viewer
        .0
        .read_with(stage.cx, |view, cx| view.focus_handle(cx));
    assert!(stage.act(viewer.1, |window, _| focus.is_focused(window)));
}

fn manifest(folder: &std::path::Path, file: &str) {
    let text = format!(
        r#"{{ "kind": "recording", "date": "2026-12-26", "created_unix_ms": 1, "duration_ms": 1,
        "full_audio": null,
        "tracks": [{{ "id": "a", "kind": "stream_video", "label": "", "user_id": null,
        "file": "{file}", "start_offset_ms": 0, "duration_ms": 1, "bytes": 1 }}] }}"#
    );
    std::fs::write(folder.join("manifest.json"), text).unwrap();
}

#[gpui_kit::test]
fn a_file_of_a_recording_is_left_alone(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let folder = stage.folder.path().join("recordings/2026-12-26 13-52-51");
    std::fs::create_dir_all(&folder).unwrap();
    let file: PathBuf = folder.join("stream.png");
    std::fs::write(&file, png(100, 100)).unwrap();
    manifest(&folder, "stream.png");
    let viewer = stage.open(std::slice::from_ref(&file));
    for key in ["delete", "f2"] {
        stage.press(&viewer, key);
        stage.until_said(&viewer, "This file belongs to a recording.");
        assert!(!stage.has_dialog(&viewer));
    }
    assert!(file.exists() && stage.app.trash.contents().is_empty());
    // All of the menu has room in it.
    (stage.cx).simulate_window_resize(viewer.1, size(px(700.0), px(700.0)));
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Open in Media");
    let mut page = None;
    stage.until("the page", |cx| {
        page = cx.windows().into_iter().find(|window| *window != viewer.1);
        page.is_some()
    });
    let services = stage.app.services.clone();
    services.request(Request::ShowWindow);
    let page = page.unwrap();
    let pages = stage.act(page, |window, _| window.try_find("media-view").is_some());
    assert!(pages, "the page Media is shown");
}

#[gpui_kit::test]
fn the_page_opens_the_recording_that_was_asked_for(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let root = stage.folder.path().join("recordings");
    for name in ["2026-12-26 13-52-51", "2026-12-27 13-52-51"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        manifest(&root.join(name), "stream.mkv");
    }
    let (page, window) = stage.app.open_page::<MediaPage>(stage.cx);
    let part = "take/2026-12-26 13-52-51";
    stage.act(window, |window, cx| {
        page.update(cx, |page, cx| Page::go_to(page, part, window, cx));
    });
    let expected = root.join("2026-12-26 13-52-51");
    stage.until("the recording", |cx| {
        page.read_with(cx, |page, cx| {
            let player = page.recording_player();
            player.is_some_and(|player| player.read(cx).folder() == expected)
        })
    });
}

#[gpui_kit::test]
fn a_version_says_of_what_it_is_one(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("a v2.png", 200)]);
    let real: Vec<PathBuf> = files.iter().map(|file| real_path(file).unwrap()).collect();
    let mut doc = EditDoc::new(&real[0], ContentId::quick(&real[0]).unwrap());
    doc.versions.push(FileVersion {
        number: 2,
        path: deck_media::AnyPath(real[1].clone()),
        content: ContentId::quick(&real[1]).unwrap(),
        created_unix_ms: 1,
        edit: None,
    });
    stage.app.services.edits.store().put(&doc).unwrap();
    let viewer = stage.open(&files[1..]);
    let title = |stage: &mut Stage<'_>| viewer.0.read_with(stage.cx, |view, _| view.title());
    stage.until("the title", |cx| {
        let title = viewer.0.read_with(cx, |view, _| view.title());
        title.is_some_and(|title| title.contains("a version of a.png"))
    });
    // A blank comes before a point.
    stage.press(&viewer, "pagedown");
    assert_eq!(title(&mut stage).unwrap(), "a.png");
}
