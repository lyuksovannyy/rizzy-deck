//! The viewer: files from the command line, the clipboard history, a dialog and a drop, going through a folder,
//! sizes, turns, animations, and what is said when a file cannot be shown. All files are made up here.

#[path = "support/menu.rs"]
mod menu;

use deck_clipboard::backend::Backend as _;
use deck_clipboard::content::{Content, PNG};
use deck_core::flume;
use deck_recorder::RecorderError;
use deck_recorder::takes::fake::FakeFile;
use deck_recorder::takes::{About, AboutSound, SaveEnd, Saved, StillError};
use gpui_kit::base::Root;
use gpui_kit::test::{ClickOptions, TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, ExternalPaths, FileDropEvent,
    HeadlessAppContext, Modifiers, MouseButton, PinchEvent, PlatformInput, ScrollDelta,
    TestAppContext, TouchPhase, Window, WindowVisibility, point, px, size,
};
use image::codecs::gif::GifEncoder;
use image::{Delay, Frame, Rgba, RgbaImage};
use menu::Menus;
use rizzy_deck::cli::{RemoteCommand, SentPath};
use rizzy_deck::clipboard::HistoryView;
use rizzy_deck::mod_key;
use rizzy_deck::pages::media::{MediaPage, RecordingPlayer};
use rizzy_deck::pages::scan::ScanPage;
use rizzy_deck::pages::soundboard::SoundboardPage;
use rizzy_deck::scan::ScanView;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::viewer::ViewJob;
use rizzy_deck::services::{
    Backends, ExportWork, PlaybackSystem, Request, ServiceError, ServiceId,
};
use rizzy_deck::shell;
use rizzy_deck::viewer::{REST, ViewerView, Zoom};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

type Viewer = (Entity<ViewerView>, AnyWindowHandle);

struct Stage<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    folder: tempfile::TempDir,
}

fn views<V: 'static>(cx: &mut TestAppContext) -> Vec<(Entity<V>, AnyWindowHandle)> {
    let windows = cx.windows().into_iter();
    let views = windows.filter_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<V>().ok()?, window))
    });
    views.collect()
}

impl<'a> Stage<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        std::fs::create_dir(folder.path().join("pictures")).unwrap();
        Self { cx, app, folder }
    }

    /// Only the viewer, as when nothing ran before a file was opened. The rest starts these back ends once it is
    /// wanted.
    fn alone(cx: &'a mut TestAppContext, change: impl FnOnce(&mut Backends)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::prepare(folder.path()).unwrap();
        app.install(cx);
        let mut backends = app.backends();
        change(&mut backends);
        app.services.start_viewing(&mut backends);
        assert!(app.services.wait_started(SECOND * 20));
        let services = app.services.clone();
        cx.update(|cx| shell::run_viewer_alone(move |_| services.start_rest(backends), cx));
        std::fs::create_dir(folder.path().join("pictures")).unwrap();
        Self { cx, app, folder }
    }

    /// Whether more than the viewer was started, as far as the shortcuts show it, which come last.
    fn runs_all(&self) -> bool {
        let shortcuts = self.app.services.shortcuts.system_status();
        !matches!(shortcuts, Err(ServiceError::Off(_)))
    }

    /// Has a command of a second process carried out. `None` if this one is about to end and does not answer.
    fn send(&mut self, command: RemoteCommand) -> Option<Result<(), String>> {
        let (reply, answer) = flume::bounded(1);
        self.app.services.request(Request::Remote(command, reply));
        self.until("the answer", |_| {
            !answer.is_empty() || answer.is_disconnected()
        });
        answer.try_recv().ok()
    }

    /// Whether the process is about to end.
    fn is_ending(&mut self) -> bool {
        self.send(RemoteCommand::Settings {
            id: Some("not.there".into()),
        })
        .is_none()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("pictures").join(name)
    }

    fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
        let file = self.path(name);
        std::fs::write(&file, contents).unwrap();
        file
    }

    /// Pictures with these names and widths, all 300 high.
    fn pictures(&self, all: &[(&str, u32)]) -> Vec<PathBuf> {
        let all = all.iter();
        all.map(|(name, width)| self.file(name, &png(*width, 300)))
            .collect()
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        settle(self.cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            done(cx)
        });
    }

    /// A film or a song as this says, which the stand-in for ffmpeg reads.
    fn media(&self, name: &str, about: FakeFile) -> PathBuf {
        // How a file begins says what it is.
        let start: &[u8] = match name.rsplit('.').next() {
            Some("mp4") => b"\0\0\0\x18ftypisom\0\0\0\0isommp41",
            Some("mkv" | "webm") => b"\x1a\x45\xdf\xa3",
            Some("flac") => b"fLaC",
            _ => b"ID3\x04\0\0\0\0\0\0",
        };
        let file = self.file(name, start);
        self.app.media.add(file.clone(), about);
        file
    }

    /// Waits until the video or the sound is on the stage.
    fn player(&mut self, viewer: &Viewer) -> Entity<RecordingPlayer> {
        let view = viewer.0.clone();
        self.until("the player", |cx| {
            view.read_with(cx, |view, _| view.player().is_some())
        });
        view.read_with(self.cx, |view, _| view.player().unwrap())
    }

    /// Whether it plays, and where it is in seconds.
    fn now(&mut self, player: &Entity<RecordingPlayer>) -> (bool, f64) {
        player.read_with(self.cx, |player, _| {
            (player.is_playing(), player.position().as_secs_f64())
        })
    }

    fn until_player(
        &mut self,
        what: &str,
        player: &Entity<RecordingPlayer>,
        done: impl Fn(&RecordingPlayer) -> bool,
    ) {
        self.until(what, |cx| player.read_with(cx, |player, _| done(player)));
    }

    /// Opens files as a second process asks for it.
    fn ask(&mut self, files: &[PathBuf]) {
        let files = files.iter().cloned().map(SentPath).collect();
        let command = RemoteCommand::Open {
            files,
            activation: Some("a token".into()),
        };
        let (reply, answer) = flume::bounded(1);
        self.app.services.request(Request::Remote(command, reply));
        self.until("the answer", |_| !answer.is_empty());
        assert_eq!(answer.recv().unwrap(), Ok(()));
    }

    /// Opens files, and waits for what they show.
    fn open(&mut self, files: &[PathBuf]) -> Viewer {
        let before = views::<ViewerView>(self.cx).len();
        self.ask(files);
        self.until("the viewer", |cx| views::<ViewerView>(cx).len() > before);
        let viewer = views(self.cx).pop().unwrap();
        self.act(viewer.1, |window, _| window.activate_window());
        self.read(&viewer);
        viewer
    }

    fn read(&mut self, (view, _): &Viewer) {
        self.until("reading", |cx| {
            view.read_with(cx, |view, _| !view.is_reading())
        });
    }

    fn act<T>(
        &mut self,
        window: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        let result = self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        });
        // It may have closed.
        let _ = (self.cx).update_window(window, |_, window, cx| window.render_frame(cx));
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn press(&mut self, viewer: &Viewer, keys: &str) {
        self.act(viewer.1, |window, cx| window.press(keys, cx));
        if self.cx.windows().contains(&viewer.1) {
            self.read(viewer);
        }
    }

    /// The name of the file, its place, and how many there are.
    fn at(&mut self, (view, _): &Viewer) -> (String, usize, usize) {
        view.read_with(self.cx, |view, _| {
            let name = view.file().and_then(|file| file.file_name());
            let name = name.map(|name| name.to_string_lossy().into_owned());
            (
                name.unwrap_or_default(),
                view.position().unwrap_or(0),
                view.count(),
            )
        })
    }

    fn zoom(&mut self, (view, _): &Viewer) -> String {
        view.read_with(self.cx, |view, _| view.zoom_label())
    }

    fn size(&mut self, (view, _): &Viewer) -> Option<(u32, u32)> {
        view.read_with(self.cx, |view, _| view.picture_size())
    }

    /// What an element says.
    fn says(&mut self, viewer: &Viewer, id: &'static str) -> Option<String> {
        self.act(viewer.1, |window, _| {
            let found = window.try_find(id)?;
            found.label().map(str::to_owned)
        })
    }

    fn click(&mut self, viewer: &Viewer, id: &'static str) {
        self.act(viewer.1, |window, cx| window.click(id, cx));
        self.read(viewer);
    }

    fn scroll(&mut self, viewer: &Viewer, delta: ScrollDelta) {
        self.act(viewer.1, |window, cx| window.scroll("stage", delta, cx));
        self.read(viewer);
    }

    /// The size of the picture that other programs get now.
    fn copied(&mut self) -> (u32, u32) {
        let clipboard = self.app.clipboard.clone();
        self.until("the picture", |_| clipboard.paste().get(PNG).is_some());
        let copied = clipboard.paste();
        let copied = image::load_from_memory(copied.get(PNG).unwrap()).unwrap();
        (copied.width(), copied.height())
    }

    /// Whether this has the keyboard.
    fn is_focused(&mut self, viewer: &Viewer, id: &'static str) -> bool {
        self.act(viewer.1, |window, _| {
            window
                .try_find(id)
                .is_some_and(|it| it.focused() == Some(true))
        })
    }

    /// Presses Tab until this has the keyboard.
    fn tab_to(&mut self, viewer: &Viewer, id: &'static str) {
        for _ in 0..30 {
            if self.is_focused(viewer, id) {
                return;
            }
            self.act(viewer.1, |window, cx| window.press("tab", cx));
        }
        panic!("Tab does not come to {id}");
    }

    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let picture = RgbaImage::from_pixel(width, height, Rgba([200, 120, 40, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Pictures of 40 x 30 pixels, each shown for so many milliseconds.
fn gif(times: &[u32]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = GifEncoder::new(&mut data);
    for (index, time) in times.iter().enumerate() {
        let picture = RgbaImage::from_pixel(40, 30, Rgba([index as u8 * 60, 0, 0, 255]));
        let time = Delay::from_numer_denom_ms(*time, 1);
        encoder
            .encode_frame(Frame::from_parts(picture, 0, 0, time))
            .unwrap();
    }
    drop(encoder);
    data
}

#[gpui_kit::test]
fn a_file_opens_once_and_others_beside_it(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 500)]);
    let first = stage.open(&files[..1]);
    assert_eq!(stage.at(&first), ("a.png".into(), 1, 2));
    assert_eq!(stage.size(&first), Some((400, 300)));
    // It comes to the front in place of another window.
    stage.ask(&files[..1]);
    stage.cx.run_until_parked();
    assert_eq!(views::<ViewerView>(stage.cx).len(), 1);
    let second = stage.open(&files[1..]);
    assert_ne!(first.1, second.1);
    assert_eq!(stage.at(&second), ("b.png".into(), 2, 2));
    // Nothing else opens with it.
    assert_eq!(stage.cx.windows().len(), 2);

    stage.press(&second, "escape");
    assert_eq!(stage.cx.windows(), [first.1]);
    stage.app.services.request(Request::HideAll);
    stage.until("closing", |cx| cx.windows().is_empty());
}

#[gpui_kit::test]
fn the_folder_is_gone_through_with_keys(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("p1.png", 100), ("p2.png", 200), ("p10.png", 300)]);
    // A sound is not among pictures.
    stage.file("song.flac", b"fLaC");
    let viewer = stage.open(&files[..1]);
    for (keys, name, at) in [
        ("pagedown", "p2.png", 2),
        ("right", "p10.png", 3),
        ("space", "p10.png", 3),
        ("pageup", "p2.png", 2),
        ("left", "p1.png", 1),
        ("left", "p1.png", 1),
        ("end", "p10.png", 3),
        ("home", "p1.png", 1),
        ("space", "p2.png", 2),
    ] {
        stage.press(&viewer, keys);
        assert_eq!(stage.at(&viewer), (name.into(), at, 3), "{keys}");
    }
    assert_eq!(stage.size(&viewer), Some((200, 300)));
    stage.press(&viewer, "end");
    stage.press(&viewer, "right");
    let note = stage.says(&viewer, "viewer-note");
    assert_eq!(note.as_deref(), Some("Last file"));
    stage.wait(Duration::from_secs(2));
    assert_eq!(stage.says(&viewer, "viewer-note"), None);
    // The wheel does the same, but only at a size at which nothing is hidden.
    let notch = |by: f32| ScrollDelta::Lines(point(0.0, by * 3.0));
    stage.scroll(&viewer, notch(1.0));
    assert_eq!(stage.at(&viewer).0, "p2.png");
    stage.scroll(&viewer, notch(-1.0));
    assert_eq!(stage.at(&viewer).0, "p10.png");
    // A touchpad never does.
    stage.scroll(&viewer, ScrollDelta::Pixels(point(px(0.0), px(400.0))));
    assert_eq!(stage.at(&viewer).0, "p10.png");

    // What happens in the folder is seen when the user comes back.
    std::fs::remove_file(&files[2]).unwrap();
    stage.pictures(&[("p3.png", 350)]);
    let view = viewer.0.clone();
    let page = stage.app.open_page::<ScanPage>(stage.cx).1;
    stage.act(page, |window, _| window.activate_window());
    stage.act(viewer.1, |window, _| window.activate_window());
    stage.until("the state", |cx| {
        view.read_with(cx, |view, _| view.picture_size().is_none())
    });
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(
        state.starts_with("This file is not there any more."),
        "{state}"
    );
    stage.press(&viewer, "pageup");
    assert_eq!(stage.at(&viewer), ("p3.png".into(), 3, 3));
    assert_eq!(stage.size(&viewer), Some((350, 300)));
}

#[gpui_kit::test]
fn several_files_are_a_list_of_their_own(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200), ("c.png", 300)]);
    let viewer = stage.open(&[files[2].clone(), files[0].clone()]);
    assert_eq!(stage.at(&viewer), ("c.png".into(), 1, 2));
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer), ("a.png".into(), 2, 2));
    // A folder opens at its first picture.
    let folder = stage.folder.path().join("pictures");
    let viewer = stage.open(&[folder]);
    stage.until("the first one", |cx| {
        viewer
            .0
            .read_with(cx, |view, _| view.picture_size() == Some((100, 300)))
    });
    assert_eq!(stage.at(&viewer), ("a.png".into(), 1, 3));
}

#[gpui_kit::test]
fn the_size_changes_around_the_pointer(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 4000), ("b.png", 100)]);
    let viewer = stage.open(&files[..1]);
    (stage.cx).simulate_window_resize(viewer.1, size(px(1000.0), px(700.0)));
    assert_eq!(stage.zoom(&viewer), "Fit");
    stage.press(&viewer, "1");
    assert_eq!(stage.zoom(&viewer), "100 %");
    stage.press(&viewer, "=");
    assert_eq!(stage.zoom(&viewer), "125 %");
    stage.press(&viewer, "-");
    stage.press(&viewer, "-");
    assert_eq!(stage.zoom(&viewer), "80 %");
    // It is wider than the window, so the arrows and the wheel move along it.
    for keys in ["right", "left", "up", "down"] {
        stage.press(&viewer, keys);
    }
    stage.scroll(&viewer, ScrollDelta::Lines(point(0.0, -3.0)));
    assert_eq!(stage.at(&viewer).0, "a.png");
    stage.press(&viewer, "0");
    assert_eq!(stage.zoom(&viewer), "Fit");
    let middle = ClickOptions::new().with_button(MouseButton::Middle);
    for expected in ["100 %", "Fit"] {
        stage.act(viewer.1, |window, cx| {
            window.click_with_options("stage", middle, cx);
        });
        assert_eq!(stage.zoom(&viewer), expected);
    }
    // The wheel with Ctrl, and two fingers.
    stage.act(viewer.1, |window, cx| {
        let position = window.find("stage").bounds().center();
        let wheel = gpui_kit::ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0.0, 3.0)),
            modifiers: Modifiers::secondary_key(cx),
            ..Default::default()
        };
        window.dispatch_event(PlatformInput::Scroll(wheel), cx);
        let pinch = PinchEvent {
            position,
            delta: 1.0,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        };
        window.dispatch_event(PlatformInput::Pinch(pinch), cx);
    });
    // 4000 pixels on the 2000 of the screen that the window has, a quarter more and twice that.
    assert_eq!(stage.zoom(&viewer), "100 %");
    // Another file starts anew.
    stage.press(&viewer, "pagedown");
    assert_eq!(
        (stage.at(&viewer).0, stage.zoom(&viewer)),
        ("b.png".into(), "Fit".into())
    );
}

#[gpui_kit::test]
fn turning_is_only_for_the_eye(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 500)]);
    let before = std::fs::read(&files[0]).unwrap();
    let viewer = stage.open(&files[..1]);
    stage.press(&viewer, "]");
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    stage.click(&viewer, "turn-right");
    assert_eq!(stage.size(&viewer), Some((400, 300)));
    // Both before the first one is done.
    stage.act(viewer.1, |window, cx| {
        window.press("[", cx);
        window.press("[", cx);
        window.press("[", cx);
    });
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    // The window remembers it.
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.size(&viewer), Some((500, 300)));
    stage.press(&viewer, "pageup");
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    assert_eq!(std::fs::read(&files[0]).unwrap(), before);
    // What is copied is what is seen.
    stage.press(&viewer, mod_key!("c"));
    assert_eq!(stage.copied(), (300, 400));
    // It is in the history like all that is copied.
    let history = stage.app.services.clipboard.engine().unwrap();
    stage.until("the entry", |_| history.snapshot().entries.len() == 1);
    stage.press(&viewer, mod_key!("shift-c"));
    let copied = stage.cx.read_from_clipboard().and_then(|it| it.text());
    assert_eq!(copied, Some(files[0].display().to_string()));
    stage.press(&viewer, mod_key!("enter"));
    let shown = files[0].display().to_string();
    let opened = stage.app.opened.clone();
    stage.until("the folder", |_| opened.list() == [shown.clone()]);
}

#[gpui_kit::test]
fn the_ends_of_a_folder_are_found_from_a_file_that_is_gone(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[
        ("a.png", 100),
        ("b.png", 200),
        ("c.png", 300),
        ("d.png", 400),
    ]);
    for (key, name, at) in [("end", "d.png", 3), ("home", "a.png", 1)] {
        let viewer = stage.open(&files[2..3]);
        let gone = std::fs::read(&files[2]).unwrap();
        std::fs::remove_file(&files[2]).unwrap();
        // It looks again when somebody comes back to the window.
        let other = stage.app.open_page::<ScanPage>(stage.cx).1;
        stage.act(other, |window, _| window.activate_window());
        stage.act(viewer.1, |window, _| window.activate_window());
        let view = viewer.0.clone();
        stage.until("the folder", |cx| {
            view.read_with(cx, |view, _| view.count() == 3)
        });
        stage.read(&viewer);
        assert_eq!(stage.at(&viewer), ("c.png".into(), 0, 3));
        stage.press(&viewer, key);
        assert_eq!(stage.at(&viewer), (name.into(), at, 3));
        stage.press(&viewer, "escape");
        std::fs::write(&files[2], gone).unwrap();
    }
}

#[gpui_kit::test]
fn a_file_that_is_given_twice_is_there_once(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    let given = [&files[0], &files[0], &files[1], &files[0]].map(Clone::clone);
    let viewer = stage.open(&given);
    assert_eq!(stage.at(&viewer), ("a.png".into(), 1, 2));
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer), ("b.png".into(), 2, 2));
}

#[gpui_kit::test]
fn the_arrows_move_along_a_picture_only_where_it_goes_on(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let high = stage.file("a.png", &png(20, 5000));
    let wide = stage.file("b.png", &png(5000, 20));
    let viewer = stage.open(&[high]);
    stage.press(&viewer, "1");
    assert_eq!(stage.zoom(&viewer), "100 %");
    // It has no more to the right, so that is the next file.
    stage.press(&viewer, "down");
    assert_eq!(stage.at(&viewer).0, "a.png");
    stage.press(&viewer, "right");
    assert_eq!(stage.at(&viewer).0, "b.png");
    stage.press(&viewer, "1");
    stage.press(&viewer, "left");
    assert_eq!(stage.at(&viewer).0, "b.png", "it goes on there");
    drop(wide);
}

#[gpui_kit::test]
fn the_keyboard_stays_when_a_button_goes(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("d.png", 400)]);
    stage.media("b.mp4", FakeFile::video(640, 360));
    stage.file("c.png", b"Dear diary");
    let viewer = stage.open(&files[..1]);
    // From the buttons of a picture to those of a video, and from there to a file that has neither.
    stage.tab_to(&viewer, "next");
    stage.press(&viewer, "space");
    stage.player(&viewer);
    assert_eq!(stage.at(&viewer).0, "b.mp4");
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "c.png");
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "d.png");
    stage.tab_to(&viewer, "larger");
    stage.press(&viewer, "pageup");
    assert_eq!(stage.at(&viewer).0, "c.png");
    stage.press(&viewer, "pageup");
    assert_eq!(stage.at(&viewer).0, "b.mp4");
    stage.press(&viewer, "escape");
    assert!(!stage.cx.windows().contains(&viewer.1));
}

#[gpui_kit::test]
fn the_keys_work_from_every_button(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("c.png", 400)]);
    stage.file("b.png", b"Dear diary");
    let viewer = stage.open(&files[..1]);
    stage.tab_to(&viewer, "viewer-menu");
    let menus = Menus(viewer.1);
    menus.press(stage.cx, "enter");
    assert!(!menus.items(stage.cx).is_empty());
    // These are for the menu.
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "a.png");
    menus.press(stage.cx, "escape");
    assert!(menus.items(stage.cx).is_empty());
    assert!(stage.is_focused(&viewer, "viewer-menu"));
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "b.png");
    // The button of an error, too.
    stage.tab_to(&viewer, "viewer-help");
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "c.png");
    stage.tab_to(&viewer, "viewer-menu");
    stage.press(&viewer, "escape");
    assert!(!stage.cx.windows().contains(&viewer.1));
}

#[gpui_kit::test]
fn a_new_window_has_a_pixel_for_each_of_the_picture(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // The screen of a test has two pixels for each of a window, and 1920 x 1080 of the latter.
    let file = stage.file("a.png", &png(2400, 1400));
    let viewer = stage.open(&[file]);
    let stage_size = stage.act(viewer.1, |window, _| {
        assert_eq!(window.scale_factor(), 2.0);
        window.find("stage").bounds().size
    });
    assert_eq!(stage.zoom(&viewer), "Fit");
    let is_near = |a: f32, b: f32| (a - b).abs() < 50.0;
    assert!(is_near(stage_size.width.into(), 1200.0), "{stage_size:?}");
    assert!(is_near(stage_size.height.into(), 700.0), "{stage_size:?}");
}

#[gpui_kit::test]
fn an_animation_that_is_turned_twice_stays_where_it_is(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.gif", &gif(&[60_000; 5]));
    let viewer = stage.open(&[file]);
    let view = viewer.0.clone();
    stage.press(&viewer, "space");
    let shows = |stage: &mut Stage<'_>, index: usize, size: (u32, u32)| {
        stage.until("the picture", |cx| {
            view.read_with(cx, |view, _| {
                view.playing() == Some((index, false)) && view.picture_size() == Some(size)
            })
        });
    };
    for index in 1..4 {
        stage.press(&viewer, ".");
        shows(&mut stage, index, (40, 30));
    }
    // The second key comes before the first one is done.
    stage.act(viewer.1, |window, cx| {
        window.press("]", cx);
        window.press("]", cx);
        window.press("]", cx);
    });
    shows(&mut stage, 3, (30, 40));
    stage.act(viewer.1, |window, cx| {
        window.press("]", cx);
        window.press(",", cx);
    });
    shows(&mut stage, 2, (40, 30));
    stage.act(viewer.1, |window, cx| {
        window.press("]", cx);
        window.press(".", cx);
    });
    shows(&mut stage, 3, (30, 40));
}

#[gpui_kit::test]
fn what_is_left_is_not_read_to_its_end(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let photo = stage.file("a.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    stage.pictures(&[("b.png", 100), ("c.png", 200), ("d.png", 300)]);
    let stills = stage.app.stills.clone();
    let viewer = stage.open(&[photo]);
    stage.press(&viewer, "end");
    assert_eq!(stage.at(&viewer).0, "d.png");
    // Each key comes before the threads get to do something.
    let press = |stage: &mut Stage<'_>, keys: &str| {
        let pressed = stage.cx.update_window(viewer.1, |_, window, cx| {
            window.render_frame(cx);
            window.press(keys, cx);
        });
        pressed.unwrap();
    };
    press(&mut stage, "home");
    press(&mut stage, "end");
    stage.read(&viewer);
    assert_eq!(
        (stage.at(&viewer).0, stills.given_up()),
        ("d.png".into(), 1)
    );
    // It is read anew when it is wanted again, and is not taken for a broken one.
    press(&mut stage, "home");
    press(&mut stage, "end");
    press(&mut stage, "home");
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((60, 40)));
    assert_eq!(stills.given_up(), 2);
    // The same when the window is closed.
    stage.press(&viewer, "end");
    press(&mut stage, "home");
    press(&mut stage, "escape");
    // The view goes with the next update, once the test has let go of it, too.
    drop(viewer);
    stage.cx.update(|_| {});
    stage.until("the end of it", |_| stills.given_up() == 3);
}

#[gpui_kit::test]
fn what_was_copied_outlives_the_viewer_alone(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    let clipboard = stage.app.clipboard.clone();
    for (keys, is_text) in [(mod_key!("c"), false), (mod_key!("shift-c"), true)] {
        let viewer = stage.open(&files);
        // Closed before the picture is ready.
        stage.act(viewer.1, |window, cx| {
            window.press(keys, cx);
            window.press("escape", cx);
        });
        assert!(stage.cx.windows().is_empty());
        if is_text {
            let path = files[0].display().to_string();
            stage.until("the path", |_| {
                clipboard.paste().plain_text() == Some(path.clone())
            });
        } else {
            assert_eq!(stage.copied(), (400, 300));
        }
        stage.wait(SECOND * 600);
        // It still answers.
        assert_eq!(
            stage.send(RemoteCommand::Hide),
            Some(Ok(())),
            "nobody could paste it any more"
        );
        assert!(stage.cx.windows().is_empty() && !stage.runs_all());
    }
    // The command that installs ffmpeg is of use only elsewhere.
    let missing = || StillError::Recorder(RecorderError::FfmpegMissing { hint: "".into() });
    stage.app.stills.fail(Some(missing));
    let photo = stage.file("b.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    let viewer = stage.open(&[photo]);
    if stage.says(&viewer, "copy-ffmpeg").is_some() {
        let puts = clipboard.puts().len();
        stage.click(&viewer, "copy-ffmpeg");
        stage.until("the command", |_| clipboard.puts().len() > puts);
    }
    stage.press(&viewer, "escape");
    assert_eq!(stage.send(RemoteCommand::Hide), Some(Ok(())));
    // Something else is copied elsewhere.
    clipboard.copy(Content::text("other"));
    stage.wait(SECOND * 2);
    assert!(stage.is_ending());
    clipboard.stop();
}

#[gpui_kit::test]
fn a_picture_that_is_not_copied_is_not_called_so(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    stage.app.clipboard.refuse(true);
    let viewer = stage.open(&files);
    stage.press(&viewer, mod_key!("c"));
    let mut said = None;
    for _ in 0..400 {
        said = stage.says(&viewer, "viewer-note");
        if said.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let said = said.unwrap();
    assert!(
        said.starts_with("The picture could not be copied. "),
        "{said}"
    );
    stage.press(&viewer, "escape");
    assert!(stage.is_ending());
}

#[gpui_kit::test]
fn an_animation_plays_pauses_and_goes_by_pictures(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.file("a.gif", &gif(&[100, 200, 300]));
    stage.pictures(&[("b.png", 100)]);
    let viewer = stage.open(&[file]);
    let now = |stage: &mut Stage<'_>| viewer.0.read_with(stage.cx, |view, _| view.playing());
    let view = viewer.0.clone();
    let reaches = |stage: &mut Stage<'_>, index: usize| {
        // The thread that reads has its own time, and the clock of the test stands still meanwhile.
        for _ in 0..400 {
            if view.read_with(stage.cx, |view, _| view.playing().map(|it| it.0)) == Some(index) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
            stage.wait(Duration::from_millis(10));
        }
        panic!("{index} was not shown");
    };
    assert_eq!(stage.size(&viewer), Some((40, 30)));
    for index in [1, 2, 0, 1] {
        reaches(&mut stage, index);
    }
    stage.press(&viewer, "space");
    let paused = now(&mut stage).unwrap();
    assert!(!paused.1);
    stage.wait(Duration::from_secs(5));
    assert_eq!(now(&mut stage), Some(paused));
    assert_eq!(stage.at(&viewer).0, "a.gif");
    let next = (paused.0 + 1) % 3;
    stage.press(&viewer, ".");
    assert_eq!(now(&mut stage), Some((next, false)));
    if next > 0 {
        stage.press(&viewer, ",");
        assert_eq!(now(&mut stage), Some((next - 1, false)));
    }
    // Turned, it stays at the same picture.
    let at = now(&mut stage).unwrap().0;
    stage.press(&viewer, "]");
    stage.until("the turn", |cx| {
        view.read_with(cx, |view, _| view.picture_size() == Some((30, 40)))
    });
    assert_eq!(now(&mut stage), Some((at, false)));
    // Without a loop it ends with its last picture.
    stage.press(&viewer, "l");
    stage.press(&viewer, "space");
    reaches(&mut stage, 2);
    stage.wait(Duration::from_secs(1));
    assert_eq!(now(&mut stage), Some((2, false)));
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "b.png");
    assert_eq!(now(&mut stage), None);
}

#[gpui_kit::test]
fn what_cannot_be_shown_says_why(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let good = stage.pictures(&[("z.png", 100)]);
    let text = stage.file("a.png", b"Dear diary");
    let mut cut = png(400, 300);
    cut.truncate(200);
    stage.file("b.png", &cut);
    let mut huge = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
    huge.extend(30_000_u32.to_le_bytes());
    huge.extend(20_000_u32.to_le_bytes());
    huge.extend(b"\x01\0\x18\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    stage.file("c.bmp", &huge);
    let viewer = stage.open(&[text]);
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(state.contains("cannot show this file"), "{state}");
    stage.click(&viewer, "viewer-help");
    assert_eq!(stage.app.opened.list().len(), 1);
    stage.press(&viewer, "pagedown");
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(state.starts_with("This picture is damaged."), "{state}");
    stage.press(&viewer, "pagedown");
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(
        state.contains("30000 × 20000 pixels need 2.2 GB."),
        "{state}"
    );
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.says(&viewer, "empty-state"), None);
    assert_eq!(stage.size(&viewer), Some((100, 300)));

    let gone = stage.path("gone.png");
    let viewer = stage.open(&[gone]);
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(
        state.starts_with("This file is not there any more."),
        "{state}"
    );
    stage.click(&viewer, "viewer-help");
    assert_eq!(stage.at(&viewer).0, "z.png");
    drop(good);
}

#[gpui_kit::test]
fn an_empty_window_takes_what_is_dropped_or_chosen(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    let viewer = stage.open(&[]);
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert_eq!(state, "Open a picture, video or sound. Or drop one here.");
    let position = point(px(200.0), px(200.0));
    let paths = ExternalPaths(files[1..].iter().cloned().collect());
    for event in [
        FileDropEvent::Entered { position, paths },
        FileDropEvent::Pending { position },
    ] {
        stage.act(viewer.1, |window, cx| {
            window.dispatch_event(PlatformInput::FileDrop(event), cx);
        });
    }
    stage.act(viewer.1, |window, _| {
        assert!(window.try_find("drop-target").is_some())
    });
    stage.act(viewer.1, |window, cx| {
        let drop = FileDropEvent::Submit { position };
        window.dispatch_event(PlatformInput::FileDrop(drop), cx);
    });
    stage.read(&viewer);
    stage.act(viewer.1, |window, _| {
        assert!(window.try_find("drop-target").is_none())
    });
    assert_eq!(stage.at(&viewer), ("b.png".into(), 2, 2));

    stage.act(viewer.1, |window, cx| window.press(mod_key!("o"), cx));
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    let first = files[0].clone();
    stage
        .cx
        .simulate_path_prompt_response(|_| Some(vec![first]));
    stage.cx.run_until_parked();
    stage.read(&viewer);
    assert_eq!(stage.at(&viewer).0, "a.png");

    // From the palette it is another window.
    let commands = stage.app.services.commands.clone();
    commands
        .invoke(&deck_core::command::Invocation::new("viewer.open_file"))
        .unwrap();
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    let second = files[1].clone();
    stage
        .cx
        .simulate_path_prompt_response(|_| Some(vec![second]));
    stage.until("the window", |cx| views::<ViewerView>(cx).len() == 2);
}

const STILL: [&str; 11] = [
    "Open File…",
    "Copy",
    "Copy Path",
    "Show in Folder",
    "Copy Text from Picture",
    "Scan QR Code",
    "Fit",
    "100 %",
    "Turn Left",
    "Turn Right",
    "Full Screen",
];

#[gpui_kit::test]
fn the_menu_has_what_can_be_done(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 400)]);
    let animation = stage.file("c.gif", &gif(&[100, 100]));
    let viewer = stage.open(&files[..1]);
    let menus = Menus(viewer.1);
    let still = [&STILL[..], &["Open Rizzy Deck"]].concat();
    menus.right_click(stage.cx, "stage");
    assert_eq!(menus.items(stage.cx), still);
    // Its keys are not those of the viewer while it is open.
    stage.act(viewer.1, |window, cx| window.press("pagedown", cx));
    assert_eq!(stage.at(&viewer).0, "a.png");
    menus.press(stage.cx, "escape");
    assert_eq!(menus.items(stage.cx), [""; 0]);
    assert!(
        stage.cx.windows().contains(&viewer.1),
        "only the menu closes"
    );
    menus.check_keys(stage.cx, &still);
    menus.take(stage.cx, "stage", "Turn Left");
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((300, 400)));
    stage.act(viewer.1, |window, cx| window.click("viewer-menu", cx));
    assert_eq!(menus.items(stage.cx), still);
    menus.choose(stage.cx, "100 %");
    assert_eq!(stage.zoom(&viewer), "100 %");
    stage.act(viewer.1, |window, cx| window.click("zoom", cx));
    assert_eq!(
        menus.items(stage.cx),
        ["Fit", "100 %", "50 %", "200 %", "400 %", "800 %"]
    );
    menus.choose(stage.cx, "200 %");
    assert_eq!(stage.zoom(&viewer), "200 %");
    // The keyboard is where it was.
    stage.press(&viewer, "0");
    assert_eq!(stage.zoom(&viewer), "Fit");

    let viewer = stage.open(&[animation]);
    let menus = Menus(viewer.1);
    let mut moving = STILL.to_vec();
    moving.splice(10..10, ["Pause", "Loop"]);
    moving.push("Open Rizzy Deck");
    menus.right_click(stage.cx, "stage");
    assert_eq!(menus.items(stage.cx), moving);
    menus.choose(stage.cx, "Pause");
    assert!(
        !viewer
            .0
            .read_with(stage.cx, |view, _| view.playing().unwrap().1)
    );
}

#[gpui_kit::test]
fn a_picture_of_the_clipboard_history_opens(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let clipboard = stage.app.services.clipboard.engine().unwrap().clone();
    stage
        .app
        .clipboard
        .copy(Content::new().with(PNG, png(420, 300)));
    stage.until("the entry", |_| !clipboard.snapshot().entries.is_empty());
    stage.app.services.request(Request::ToggleClipboard);
    stage.until("the history", |cx| views::<HistoryView>(cx).len() == 1);
    let (_, history) = views::<HistoryView>(stage.cx).pop().unwrap();
    stage.act(history, |window, _| window.activate_window());
    stage.act(history, |window, cx| window.press(mod_key!("o"), cx));
    stage.until("the viewer", |cx| {
        views::<ViewerView>(cx).len() == 1 && views::<HistoryView>(cx).is_empty()
    });
    let viewer = views::<ViewerView>(stage.cx).pop().unwrap();
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((420, 300)));
    assert_eq!(
        stage.says(&viewer, "stage").as_deref(),
        Some("Copied picture")
    );
    // It has no file.
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    let items = menus.items(stage.cx);
    assert!(
        !items
            .iter()
            .any(|item| item == "Copy Path" || item == "Show in Folder")
    );
    menus.choose(stage.cx, "Scan QR Code");
    stage.until("the scan", |cx| views::<ScanView>(cx).len() == 1);
}

#[gpui_kit::test]
fn the_bar_goes_when_the_pointer_rests(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("b.png", 400)]);
    let viewer = stage.open(&files[..1]);
    let has_bar = |stage: &mut Stage<'_>| {
        let view = viewer.0.clone();
        stage.act(viewer.1, |window, cx| view.read(cx).has_bar(window, cx))
    };
    let move_to = |stage: &mut Stage<'_>, x: f32, y: f32| {
        stage.act(viewer.1, |window, cx| {
            window.pointer_move(point(px(x), px(y)), None, cx)
        });
    };
    move_to(&mut stage, 50.0, 80.0);
    assert!(has_bar(&mut stage));
    stage.wait(REST);
    assert!(!has_bar(&mut stage));
    move_to(&mut stage, 60.0, 80.0);
    assert!(has_bar(&mut stage));
    // It stays while the pointer is on it, and while it has the keyboard.
    let bar = stage.act(viewer.1, |window, _| {
        window.find("viewer-bar").bounds().center()
    });
    move_to(&mut stage, bar.x.into(), bar.y.into());
    stage.wait(REST * 2);
    assert!(has_bar(&mut stage));
    move_to(&mut stage, 50.0, 80.0);
    stage.wait(REST);
    assert!(!has_bar(&mut stage));
    stage.act(viewer.1, |window, cx| {
        for _ in 0..9 {
            if window.find("next").focused() == Some(true) {
                return;
            }
            window.press("tab", cx);
            window.render_frame(cx);
        }
        panic!("Tab does not come to the bar");
    });
    assert!(has_bar(&mut stage));
    // Space presses the button, and the other keys go on working.
    stage.press(&viewer, "space");
    assert_eq!(stage.at(&viewer).0, "b.png");
    stage.press(&viewer, "pageup");
    assert_eq!(stage.at(&viewer).0, "a.png");
    // Full screen has nothing but the picture and the bar.
    stage.press(&viewer, "f");
    stage.act(viewer.1, |window, _| {
        assert!(window.is_fullscreen());
        assert!(window.try_find("viewer-menu").is_none());
    });
    stage.press(&viewer, "escape");
    stage.act(viewer.1, |window, _| assert!(!window.is_fullscreen()));
    assert!(stage.cx.windows().contains(&viewer.1));
    stage.press(&viewer, mod_key!("w"));
    assert!(!stage.cx.windows().contains(&viewer.1));
}

#[gpui_kit::test]
fn a_viewer_outlives_the_main_window(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400)]);
    let (_, main) = stage.app.open_page::<ScanPage>(stage.cx);
    stage
        .app
        .services
        .request(Request::View(ViewJob::of_files(files)));
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);
    let viewer = views::<ViewerView>(stage.cx).pop().unwrap();
    // There is no tray icon in a test, so closing the main window alone would end the application.
    stage.act(main, |window, _| window.activate_window());
    stage.press(&(viewer.0.clone(), main), mod_key!("w"));
    assert_eq!(stage.cx.windows(), [viewer.1]);
}

#[gpui_kit::test]
fn the_viewer_alone_starts_nothing_else(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400), ("b.png", 500)]);
    let first = stage.open(&files[..1]);
    let second = stage.open(&files[1..]);
    let film = FakeFile {
        sounds: 1,
        ..FakeFile::video(640, 360)
    };
    let film = stage.media("film.mkv", film);
    let third = stage.open(&[film]);
    let player = stage.player(&third);
    stage.until_player("playing", &player, RecordingPlayer::is_playing);
    // What was opened is remembered, and what is in a picture can be read.
    let services = stage.app.services.clone();
    assert_eq!(services.recent.status(), Ok(()));
    assert_eq!(services.scan.check(), Ok(()));
    assert_eq!(recent(&stage), ["film.mkv", "b.png", "a.png"]);

    stage.press(&third, mod_key!("w"));
    stage.press(&first, "escape");
    assert_eq!(stage.cx.windows(), [second.1]);
    assert!(!stage.runs_all());
    let off = |id| Err(ServiceError::Off(id));
    assert_eq!(services.audio.mixer().map(drop), off(ServiceId::Audio));
    assert_eq!(
        services.recorder.handle().map(drop),
        off(ServiceId::Recorder)
    );
    assert_eq!(
        services.clipboard.engine().map(drop),
        off(ServiceId::Clipboard)
    );
    assert!(stage.app.keys.bound().is_empty());
    // Nothing is left to show that it runs.
    stage.press(&second, "escape");
    assert!(stage.cx.windows().is_empty());
    assert!(!stage.runs_all());
    // A file that is opened now is for the next process.
    let open = RemoteCommand::Open {
        files: files.into_iter().map(SentPath).collect(),
        activation: None,
    };
    assert_eq!(stage.send(open), None);
}

#[gpui_kit::test]
fn the_deck_starts_from_the_viewer(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.open(&files);
    stage.act(viewer.1, |window, cx| window.click("viewer-menu", cx));
    Menus(viewer.1).choose(stage.cx, "Open Rizzy Deck");
    stage.until("the main window", |cx| cx.windows().len() == 2);
    let services = stage.app.services.clone();
    stage.until("the shortcuts", |_| {
        services.shortcuts.system_status().is_ok()
    });
    assert!(services.audio.mixer().is_ok());
    // It is the usual application from now on.
    stage.press(&viewer, "escape");
    assert_eq!(stage.cx.windows().len(), 1);
    assert!(!stage.is_ending());
}

#[gpui_kit::test]
fn a_start_in_the_tray_reaches_a_viewer_that_runs_alone(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.open(&files);
    assert_eq!(stage.send(RemoteCommand::StartDeck), Some(Ok(())));
    assert!(stage.app.services.wait_started(SECOND * 20));
    assert!(stage.runs_all());
    assert_eq!(stage.cx.windows(), [viewer.1], "no window opens for it");
    // Another one changes nothing.
    assert_eq!(stage.send(RemoteCommand::StartDeck), Some(Ok(())));
    // It goes on without the viewer, as the user did not start it for that.
    stage.press(&viewer, "escape");
    assert!(!stage.is_ending());
}

#[gpui_kit::test]
fn a_command_waits_for_the_deck_to_start(cx: &mut TestAppContext) {
    let slow = |backends: &mut Backends| {
        let open = backends.audio.clone().unwrap();
        backends.audio = Some(Arc::new(move || {
            std::thread::sleep(Duration::from_millis(300));
            open()
        }));
    };
    let mut stage = Stage::alone(cx, slow);
    let files = stage.pictures(&[("a.png", 400)]);
    stage.open(&files);
    let invoke = |id: &str| RemoteCommand::Invoke {
        id: id.into(),
        args: Default::default(),
    };
    // The mixer has it.
    assert_eq!(stage.send(invoke("mixer.mix.monitor.unmute")), Some(Ok(())));
    let unknown = stage.send(invoke("nobody.has_this")).unwrap();
    assert!(unknown.is_err());
}

#[gpui_kit::test]
fn hiding_ends_the_viewer_that_runs_alone(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    stage.open(&files);
    assert_eq!(stage.send(RemoteCommand::Hide), Some(Ok(())));
    stage.until("closing", |cx| cx.windows().is_empty());
    assert!(stage.is_ending());
    assert!(!stage.runs_all());
}

#[gpui_kit::test]
fn a_deck_without_a_tray_does_not_go_on_unseen(cx: &mut TestAppContext) {
    // There is no tray icon in a test.
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.open(&files);
    stage.send(RemoteCommand::StartDeck);
    stage.wait(SECOND * 15);
    assert_eq!(stage.cx.windows(), [viewer.1]);
    stage.press(&viewer, "escape");
    assert!(stage.cx.windows().is_empty());
    stage.wait(SECOND * 15);
    stage.until("the main window", |cx| cx.windows().len() == 1);
}

#[gpui_kit::test]
fn the_viewer_alone_waits_for_a_choice_of_files(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400), ("b.png", 500)]);
    let viewer = stage.open(&files[..1]);
    stage.app.services.request(Request::OpenFile);
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    stage.press(&viewer, "escape");
    assert!(stage.cx.windows().is_empty());
    let chosen = files[1].clone();
    stage
        .cx
        .simulate_path_prompt_response(|_| Some(vec![chosen]));
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);
    // The same, but they change their mind.
    let viewer = views(stage.cx).pop().unwrap();
    stage.app.services.request(Request::OpenFile);
    stage.until("the dialog", |cx| cx.did_prompt_for_paths());
    stage.press(&viewer, "escape");
    stage.cx.simulate_path_prompt_response(|_| None);
    stage.cx.run_until_parked();
    assert!(stage.is_ending());
    assert!(!stage.runs_all());
}

#[gpui_kit::test]
fn the_viewer_alone_waits_for_what_is_being_saved(cx: &mut TestAppContext) {
    let mut stage = Stage::alone(cx, |_| {});
    let files = stage.pictures(&[("a.png", 400)]);
    let viewer = stage.open(&files);
    let (go, goes) = flume::unbounded::<()>();
    let work: ExportWork = Arc::new(move |_: &_, _: &mut dyn FnMut(_)| {
        let _ = goes.recv();
        Ok(SaveEnd::Saved(Saved {
            version: None,
            files: Vec::new(),
            damage: None,
        }))
    });
    let exports = stage.app.services.exports.clone();
    exports.add("Film", "/nowhere", work.clone());
    stage.press(&viewer, "escape");
    assert!(stage.cx.windows().is_empty());
    // Another file can be opened meanwhile.
    let viewer = stage.open(&files);
    go.send(()).unwrap();
    stage.until("the end of the work", |_| !exports.is_busy());
    stage.wait(SECOND);
    assert!(stage.cx.windows().contains(&viewer.1));
    assert!(!stage.runs_all());
    stage.press(&viewer, "escape");
    assert!(stage.is_ending());
}

#[gpui_kit::test]
fn a_film_plays_among_the_pictures(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 400), ("c.png", 400)]);
    let film = FakeFile {
        sounds: 1,
        ..FakeFile::video(1920, 1080)
    };
    stage.media("b.mkv", film);
    let viewer = stage.open(&files[..1]);
    stage.press(&viewer, "right");
    assert_eq!(stage.at(&viewer), ("b.mkv".into(), 2, 3));
    let player = stage.player(&viewer);
    assert_eq!(stage.size(&viewer), None);
    // It begins by itself.
    stage.until_player("playing", &player, RecordingPlayer::is_playing);
    let speaker = stage.app.speaker.clone();
    stage.until("time to pass", |cx| {
        speaker.advance(Duration::from_millis(100));
        player.read_with(cx, |player, _| player.position() > SECOND)
    });
    stage.press(&viewer, "space");
    let (is_playing, at) = stage.now(&player);
    assert!(!is_playing);
    // The arrows go through the film, and other keys to the other files.
    stage.press(&viewer, "right");
    stage.until_player("the way on", &player, |player| {
        player.position().as_secs_f64() > at + 1.0
    });
    assert_eq!(stage.at(&viewer).0, "b.mkv");
    stage.press(&viewer, "home");
    stage.until_player("the start", &player, |it| it.position().is_zero());
    stage.press(&viewer, ".");
    stage.until_player("one picture", &player, |it| !it.position().is_zero());
    let (_, step) = stage.now(&player);
    assert!(step < 0.05, "{step}");
    // The controls are those of the player with a few of the viewer around them.
    for id in [
        "viewer-bar",
        "previous",
        "next",
        "turn-right",
        "loop",
        "fill-screen",
        "film",
    ] {
        stage.act(viewer.1, |window, _| {
            assert!(window.try_find(id).is_some(), "{id}");
        });
    }
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "c.png");
    assert_eq!(stage.size(&viewer), Some((400, 300)));
    drop(player);
    // Nothing of it goes on.
    let media = stage.app.media.clone();
    stage.until("the end of its streams", |_| media.open_streams() == 0);
}

#[gpui_kit::test]
fn a_film_begins_anew_and_turns(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let film = stage.media("a.mp4", FakeFile::video(640, 360));
    let next = stage.media("b.mp4", FakeFile::video(640, 360));
    let viewer = stage.open(&[film]);
    let player = stage.player(&viewer);
    let bounds = |stage: &mut Stage<'_>| {
        stage.act(viewer.1, |window, _| {
            let bounds = window.find("film").bounds();
            f32::from(bounds.size.width) / f32::from(bounds.size.height)
        })
    };
    assert!(bounds(&mut stage) > 1.7);
    stage.click(&viewer, "turn-right");
    assert!(bounds(&mut stage) < 0.6);
    stage.press(&viewer, "[");
    assert!(bounds(&mut stage) > 1.7);
    stage.press(&viewer, "]");

    // What is copied is the picture in its own size, turned as it is seen.
    stage.press(&viewer, mod_key!("c"));
    assert_eq!(stage.copied(), (360, 640));

    stage.until_player("playing", &player, RecordingPlayer::is_playing);
    stage.press(&viewer, "l");
    assert!(player.read_with(stage.cx, |player, _| player.is_looping()));
    // At its end it goes on from the start.
    stage.press(&viewer, "end");
    let speaker = stage.app.speaker.clone();
    stage.until("the start", |cx| {
        speaker.advance(Duration::from_millis(50));
        player.read_with(cx, |player, _| {
            let at = player.position().as_secs_f64();
            player.is_playing() && at > 0.0 && at < 5.0
        })
    });
    // The next one does so too, and lies as it was filmed.
    stage.press(&viewer, "pagedown");
    let other = stage.player(&viewer);
    assert_ne!(player, other);
    assert!(other.read_with(stage.cx, |player, _| player.is_looping()));
    assert!(bounds(&mut stage) > 1.7);
    // The way it was turned is remembered.
    stage.press(&viewer, "pageup");
    stage.player(&viewer);
    assert!(bounds(&mut stage) < 0.6);
    drop(next);
}

#[gpui_kit::test]
fn a_film_waits_while_nobody_can_see_it(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let film = stage.media("a.webm", FakeFile::video(640, 360));
    let song = stage.media("b.flac", FakeFile::sound());
    let viewer = stage.open(&[film]);
    let player = stage.player(&viewer);
    stage.until_player("playing", &player, RecordingPlayer::is_playing);
    let see = |stage: &mut Stage<'_>, viewer: &Viewer, visibility| {
        (stage.cx).simulate_window_visibility_change(viewer.1, visibility);
        stage.cx.run_until_parked();
    };
    see(&mut stage, &viewer, WindowVisibility::Hidden);
    assert!(!stage.now(&player).0);
    see(&mut stage, &viewer, WindowVisibility::Visible);
    assert!(stage.now(&player).0);
    // One that the user has stopped stays so.
    stage.press(&viewer, "space");
    see(&mut stage, &viewer, WindowVisibility::Hidden);
    see(&mut stage, &viewer, WindowVisibility::Visible);
    assert!(!stage.now(&player).0);

    let viewer = stage.open(&[song]);
    let player = stage.player(&viewer);
    stage.until_player("playing", &player, RecordingPlayer::is_playing);
    see(&mut stage, &viewer, WindowVisibility::Hidden);
    assert!(stage.now(&player).0);
}

#[gpui_kit::test]
fn a_song_says_what_it_is(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let about = About {
        title: Some("Low Tide".into()),
        artist: Some("The Example Band".into()),
        album: Some("Made Up".into()),
        ..About::default()
    };
    let song = FakeFile {
        about,
        ..FakeFile::sound()
    };
    let song = stage.media("01.flac", song);
    stage.media("02.mp3", FakeFile::sound());
    stage.pictures(&[("cover.png", 100)]);
    let viewer = stage.open(&[song]);
    stage.player(&viewer);
    let has_turn = |stage: &mut Stage<'_>, viewer: &Viewer| {
        stage.act(viewer.1, |window, _| window.try_find("turn-left").is_some())
    };
    assert!(!has_turn(&mut stage, &viewer));
    // Only other sounds are beside it.
    assert_eq!(stage.at(&viewer), ("01.flac".into(), 1, 2));
    let said = stage.says(&viewer, "sound");
    assert_eq!(
        said.as_deref(),
        Some("Low Tide, The Example Band \u{b7} Made Up")
    );
    // There is nothing that the bar could hide.
    stage.wait(REST * 2);
    let view = viewer.0.clone();
    assert!(stage.act(viewer.1, |window, cx| view.read(cx).has_bar(window, cx)));
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    assert_eq!(
        menus.items(stage.cx),
        [
            "Open File…",
            "Copy Path",
            "Show in Folder",
            "Pause",
            "Loop",
            "Mute",
            "Full Screen",
            "Open Rizzy Deck"
        ]
    );
    menus.press(stage.cx, "escape");
    stage.press(&viewer, "pagedown");
    stage.player(&viewer);
    assert_eq!(stage.says(&viewer, "sound").as_deref(), Some("02.mp3"));
    // A file for videos may have only a sound. There is nothing to turn then either.
    let song = stage.media("03.mp4", FakeFile::sound());
    let viewer = stage.open(&[song]);
    stage.player(&viewer);
    assert!(!has_turn(&mut stage, &viewer));
    let film = stage.media("04.mp4", FakeFile::video(640, 360));
    let viewer = stage.open(&[film]);
    stage.player(&viewer);
    assert!(has_turn(&mut stage, &viewer));
}

#[gpui_kit::test]
fn a_film_has_a_menu_and_a_choice_of_sounds(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let sound = |language: &str, title: Option<&str>| AboutSound {
        language: Some(language.into()),
        title: title.map(str::to_owned),
        is_default: false,
    };
    let film = FakeFile {
        sounds: 2,
        about: About {
            sounds: vec![sound("eng", None), sound("ger", Some("Commentary"))],
            is_hdr: true,
            ..About::default()
        },
        ..FakeFile::video(1920, 1080)
    };
    let film = stage.media("a.mkv", film);
    let viewer = stage.open(&[film]);
    let player = stage.player(&viewer);
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    assert_eq!(
        menus.items(stage.cx),
        [
            "Open File…",
            "Copy",
            "Copy Path",
            "Show in Folder",
            "Pause",
            "Loop",
            "Mute",
            "Sound",
            "Turn Left",
            "Turn Right",
            "Full Screen",
            "Open Rizzy Deck"
        ]
    );
    menus.choose(stage.cx, "Mute");
    assert!(player.read_with(stage.cx, |player, _| player.is_muted()));
    stage.press(&viewer, "m");
    assert!(!player.read_with(stage.cx, |player, _| player.is_muted()));
    let on = |stage: &mut Stage<'_>| {
        let sounds = player.read_with(stage.cx, |player, _| player.sounds_of_file());
        let on = sounds.into_iter().filter(|sound| sound.is_on);
        on.map(|sound| sound.title).collect::<Vec<_>>()
    };
    assert_eq!(on(&mut stage), ["English"]);
    stage.act(viewer.1, |window, cx| window.click("sound-of-file", cx));
    assert_eq!(menus.items(stage.cx), ["English", "German, Commentary"]);
    menus.choose(stage.cx, "German, Commentary");
    assert_eq!(on(&mut stage), ["German, Commentary"]);
    // The keyboard is where it was.
    stage.press(&viewer, "space");
    assert!(!stage.now(&player).0);
    let remark = stage.act(viewer.1, |window, _| {
        let all = window.elements().into_iter();
        let mut labels = all.filter_map(|it| it.label().map(str::to_owned));
        labels.find(|label| label.starts_with("HDR video"))
    });
    assert!(remark.is_some());
}

#[gpui_kit::test]
fn what_needs_ffmpeg_says_so(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // The pictures of phones are pictures like others if there is one.
    let photo = stage.file("a.heic", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
    let viewer = stage.open(&[photo]);
    assert_eq!(stage.size(&viewer), Some((60, 40)));
    stage.press(&viewer, "]");
    assert_eq!(stage.size(&viewer), Some((40, 60)));
    stage.press(&viewer, "escape");

    let missing = || StillError::Recorder(RecorderError::FfmpegMissing { hint: "".into() });
    stage.app.stills.fail(Some(missing));
    let viewer = stage.open(&[stage.path("a.heic")]);
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(state.starts_with("HEIC pictures need ffmpeg."), "{state}");
    // It was installed meanwhile.
    stage.app.stills.fail(None);
    stage.click(&viewer, "viewer-help");
    assert_eq!(stage.size(&viewer), Some((60, 40)));

    let broken = FakeFile {
        broken: Some("no end was found".into()),
        ..FakeFile::video(640, 360)
    };
    let film = stage.media("b.mp4", broken);
    let viewer = stage.open(&[film]);
    let state = stage.says(&viewer, "empty-state").unwrap();
    assert!(state.starts_with("This video "), "{state}");
    assert!(!state.contains("b.mp4"), "{state}");
}

/// With the real ffmpeg, but without a sound.
#[gpui_kit::test]
#[ignore = "needs ffmpeg; private: only files it makes itself"]
fn files_of_every_kind_open(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut backends = app.backends();
    let sound = backends.playback.unwrap().sound;
    backends.playback = Some(PlaybackSystem {
        sound,
        ..PlaybackSystem::system(&app.services)
    });
    app.run(backends).unwrap();
    app.install(cx);
    std::fs::create_dir(folder.path().join("pictures")).unwrap();
    let mut stage = Stage { cx, app, folder };
    let make = |stage: &Stage<'_>, name: &str, args: &str| {
        let made = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(args.split_whitespace())
            .arg(stage.path(name))
            .status();
        assert!(made.unwrap().success(), "{name}");
    };
    const VIDEO: &str = "-f lavfi -i testsrc=size=320x180:rate=30:duration=4";
    const TONE: &str = "-f lavfi -i sine=440:duration=4";
    const H264: &str = "-pix_fmt yuv420p -c:v libx264";
    let films = [
        ("1.mp4", format!("{H264} -c:a aac")),
        ("2.mov", format!("{H264} -c:a aac")),
        ("3.mkv", format!("{H264} -c:a libopus")),
        ("4.webm", "-c:v libvpx-vp9 -c:a libopus".into()),
        ("5.avi", "-c:v mpeg4 -c:a libmp3lame".into()),
        ("6.flv", "-c:v flv -c:a libmp3lame -ar 44100".into()),
        ("7.wmv", "-c:v wmv2 -c:a wmav2".into()),
        ("8.ts", format!("{H264} -c:a aac -output_ts_offset 100")),
        ("9.m2ts", format!("{H264} -c:a aac")),
        ("10.mpg", "-c:v mpeg2video -c:a mp2".into()),
        ("11.ogv", "-c:v libtheora -c:a libvorbis".into()),
        ("12.3gp", format!("{H264} -c:a aac")),
    ];
    for (name, args) in &films {
        make(&stage, name, &format!("{VIDEO} {TONE} {args}"));
    }
    make(&stage, "13.avif", &format!("{VIDEO} -frames:v 1"));
    let speaker = stage.app.speaker.clone();
    let plays = |stage: &mut Stage<'_>, viewer: &Viewer, name: &str| {
        assert_eq!(stage.at(viewer).0, name);
        let state = stage.says(viewer, "empty-state");
        assert_eq!(state, None, "{name}");
        let player = stage.player(viewer);
        stage.until(name, |cx| {
            speaker.advance(Duration::from_millis(20));
            player.read_with(cx, |player, _| player.position() > SECOND)
        });
        let remarks = player.read_with(stage.cx, |player, _| player.remarks());
        assert_eq!(remarks, [""; 0], "{name}");
        // Near its end, where a file that lies about its times has nothing.
        stage.press(viewer, "end");
        stage.press(viewer, ",");
        stage.until_player(name, &player, |player| {
            let at = player.position().as_secs_f64();
            (3.7..4.2).contains(&at) && !player.is_playing()
        });
    };
    let viewer = stage.open(&[stage.path("1.mp4")]);
    assert_eq!(stage.at(&viewer), ("1.mp4".into(), 1, films.len() + 1));
    for (name, _) in &films {
        plays(&mut stage, &viewer, name);
        assert!(stage.act(viewer.1, |window, _| window.try_find("film").is_some()));
        stage.press(&viewer, "pagedown");
    }
    assert_eq!(stage.at(&viewer).0, "13.avif");
    assert_eq!(stage.size(&viewer), Some((320, 180)));

    let songs = [
        ("1.mp3", ""),
        ("2.wav", ""),
        ("3.flac", ""),
        ("4.ogg", "-c:a libvorbis"),
        ("5.opus", "-c:a libopus"),
        ("6.m4a", "-c:a aac"),
        ("7.aac", "-c:a aac"),
        ("8.aiff", ""),
        ("9.wma", "-c:a wmav2"),
    ];
    for (name, args) in songs {
        make(&stage, name, &format!("{TONE} -metadata title=Tone {args}"));
    }
    let viewer = stage.open(&[stage.path("1.mp3")]);
    for (name, _) in songs {
        plays(&mut stage, &viewer, name);
        let said = stage.says(&viewer, "sound");
        // This format has no place for a title.
        let title = if name == "7.aac" { name } else { "Tone" };
        assert_eq!(said.as_deref(), Some(title), "{name}");
        stage.press(&viewer, "pagedown");
    }
}

/// Draws for real, though nothing of it is seen on a screen.
#[test]
#[ignore = "needs a graphics card or a driver that does without"]
fn pieces_of_a_large_picture_show_no_seam() {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let file = folder.path().join("a.png");
    // It gets brighter so slowly that no two pixels beside each other differ by much.
    let shade = |at: u32| (at * 250 / 4200) as u8;
    RgbaImage::from_fn(4200, 4200, |x, y| Rgba([shade(x), shade(y), 200, 255]))
        .save(&file)
        .unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        std::sync::Arc::new(rizzy_deck::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    cx.update(|cx| rizzy_deck::app::install(services, requests, cx));
    let window = cx
        .open_window(size(px(900.0), px(700.0)), |window, cx| {
            let items = ViewJob::of_files([file]).items;
            let view = cx.new(|cx| ViewerView::new(items, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .unwrap();
    let view = cx
        .update_window(window.into(), |root, _, cx| {
            let root = root.downcast::<Root>().unwrap();
            root.read(cx)
                .view()
                .clone()
                .downcast::<ViewerView>()
                .unwrap()
        })
        .unwrap();
    // Two pieces meet at 2047.5 on both sides, which is near the middle. When it fits, a smaller copy is drawn, whose
    // pieces meet near its end.
    let sizes = [0.8, 0.93, 1.0, 1.25, 1.37, 2.0, 3.3, 11.7].map(Zoom::At);
    for zoom in [Zoom::Fit].into_iter().chain(sizes) {
        for _ in 0..200 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            if cx.update(|cx| view.read(cx).picture_size().is_some() && !view.read(cx).is_reading())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        cx.update(|cx| view.update(cx, |view, cx| view.zoom_to(zoom, cx)));
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        let drawn = cx.capture_screenshot(window.into()).unwrap();
        let (width, height) = drawn.dimensions();
        // Away from the title and the bar, and from the sides where it ends.
        let is_picture = |pixel: &Rgba<u8>| pixel[2] == 200;
        let row: Vec<_> = (0..width)
            .map(|x| *drawn.get_pixel(x, height / 3))
            .collect();
        let column: Vec<_> = (100..height)
            .map(|y| *drawn.get_pixel(width / 3, y))
            .collect();
        for (line, channel) in [(row, 0), (column, 1)] {
            let first = line.iter().position(is_picture).expect("the picture");
            let last = line.iter().rposition(is_picture).unwrap();
            assert!(last - first > 600, "{zoom:?}: {first} to {last}");
            for (at, pair) in line[first..=last].windows(2).enumerate() {
                assert!(is_picture(&pair[0]), "{zoom:?}: {at}: {:?}", pair[0]);
                let step = pair[1][channel].abs_diff(pair[0][channel]);
                assert!(step <= 1, "{zoom:?}: {at}: {pair:?}");
            }
        }
    }
}

/// The names of the files that are remembered, the last one first.
fn recent(stage: &Stage<'_>) -> Vec<String> {
    let files = stage.app.services.recent.list().into_iter();
    let names = files.map(|file| {
        file.path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    });
    names.collect()
}

#[gpui_kit::test]
fn what_was_opened_is_remembered_and_found_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200), ("c.png", 300)]);
    let broken = stage.file("letter.png", b"Dear diary");
    let viewer = stage.open(&files[..1]);
    // Not what is only gone through, nor what could not be shown.
    stage.press(&viewer, "pagedown");
    assert_eq!(stage.at(&viewer).0, "b.png");
    assert_eq!(recent(&stage), ["a.png"]);
    stage.open(&[broken]);
    assert_eq!(recent(&stage), ["a.png"]);
    // All of several, once they are seen.
    let several = stage.open(&[files[2].clone(), files[1].clone()]);
    assert_eq!(recent(&stage), ["c.png", "a.png"]);
    stage.press(&several, "pagedown");
    assert_eq!(recent(&stage), ["b.png", "c.png", "a.png"]);
    // A folder begins with a file.
    let folder = stage.folder.path().join("pictures");
    let viewer = stage.open(&[folder]);
    let view = viewer.0.clone();
    stage.until("the first one", |cx| {
        view.read_with(cx, |view, _| view.picture_size() == Some((100, 300)))
    });
    assert_eq!(recent(&stage), ["a.png", "b.png", "c.png"]);

    stage.app.services.request(Request::HideAll);
    stage.until("closing", |cx| cx.windows().is_empty());
    let engine = stage.app.services.finder.engine().clone();
    let row = engine.query("c.png").items.into_iter().next().unwrap();
    assert_eq!(row.title, "c.png");
    let _ = engine.choose(&row, &row.primary.action).unwrap();
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);
    let viewer = views(stage.cx).pop().unwrap();
    stage.read(&viewer);
    assert_eq!(stage.at(&viewer), ("c.png".into(), 3, 4));

    // From the page as well, with a double click or a key.
    let (page, window) = stage.app.open_page::<MediaPage>(stage.cx);
    stage.act(window, |window, cx| {
        page.update(cx, |page, cx| {
            page.show(rizzy_deck::pages::media::View::Files, window, cx);
        });
    });
    // The last one that was opened is first, and "a.png" is behind it.
    stage.act(window, |window, cx| {
        let twice = ClickOptions::new().with_count(2);
        let row = window.find_all("file")[1].bounds().center();
        let first = window.find(("recent-file", 1_usize));
        assert!(first.bounds().contains(&row));
        window.click_with_options(("recent-file", 1_usize), twice, cx);
    });
    stage.until("another viewer", |cx| views::<ViewerView>(cx).len() == 2);
    stage.act(window, |window, cx| window.press("enter", cx));
    stage.cx.run_until_parked();
    assert_eq!(views::<ViewerView>(stage.cx).len(), 2, "it is open already");
}

#[gpui_kit::test]
fn a_picture_of_the_clipboard_is_not_remembered(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let item = rizzy_deck::services::viewer::Item::from(deck_media::Source::Memory {
        name: "Copied picture".into(),
        data: png(20, 20).into(),
    });
    stage.app.services.request(Request::View(ViewJob {
        items: vec![item],
        activation: None,
    }));
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);
    let viewer = views(stage.cx).pop().unwrap();
    stage.read(&viewer);
    assert_eq!(stage.size(&viewer), Some((20, 20)));
    assert!(recent(&stage).is_empty());
}

/// Drags files over a place of a window, and says whether it offers to open them.
fn drag(stage: &mut Stage<'_>, window: AnyWindowHandle, files: &[PathBuf], x: f32) -> bool {
    let position = point(px(x), px(300.0));
    let paths = ExternalPaths(files.iter().cloned().collect());
    for event in [
        FileDropEvent::Entered { position, paths },
        FileDropEvent::Pending { position },
    ] {
        stage.act(window, |window, cx| {
            window.dispatch_event(PlatformInput::FileDrop(event), cx);
        });
    }
    stage.act(window, |window, _| window.try_find("drop-target").is_some())
}

#[gpui_kit::test]
fn a_file_that_is_dropped_on_the_main_window_opens(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let files = stage.pictures(&[("a.png", 100), ("b.png", 200)]);
    let window = stage.app.open_page::<MediaPage>(stage.cx).1;
    stage
        .cx
        .simulate_window_resize(window, size(px(1000.0), px(700.0)));
    let drop = |stage: &mut Stage<'_>, x: f32| {
        let position = point(px(x), px(300.0));
        stage.act(window, |window, cx| {
            let drop = FileDropEvent::Submit { position };
            window.dispatch_event(PlatformInput::FileDrop(drop), cx);
        });
    };
    assert!(drag(&mut stage, window, &files[..1], 600.0));
    stage.act(window, |window, cx| {
        window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx);
    });
    let is_offered = |stage: &mut Stage<'_>| {
        stage.act(window, |window, _| window.try_find("drop-target").is_some())
    };
    assert!(!is_offered(&mut stage), "they left the window");
    assert!(drag(&mut stage, window, &files[..1], 600.0));
    drop(&mut stage, 600.0);
    assert!(!is_offered(&mut stage));
    stage.until("the viewer", |cx| views::<ViewerView>(cx).len() == 1);

    // Those pages do something else with files, but the sidebar beside them does not.
    stage.app.open_page::<SoundboardPage>(stage.cx);
    assert!(!drag(&mut stage, window, &files[1..], 600.0));
    drop(&mut stage, 600.0);
    stage.app.open_page::<ScanPage>(stage.cx);
    assert!(!drag(&mut stage, window, &files[1..], 600.0));
    drop(&mut stage, 600.0);
    stage.cx.run_until_parked();
    assert_eq!(views::<ViewerView>(stage.cx).len(), 1);
    assert!(drag(&mut stage, window, &files[1..], 100.0));
    drop(&mut stage, 100.0);
    stage.until("another viewer", |cx| views::<ViewerView>(cx).len() == 2);
}
