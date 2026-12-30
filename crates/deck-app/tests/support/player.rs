//! The page Media with made-up recordings in a window that is laid out but not shown. The files are read by a
//! stand-in, and the sound goes nowhere.
#![allow(dead_code, reason = "each user needs a part of it")]

#[path = "playing.rs"]
mod playing;

use deck_core::serde_json::{self, Value};
use deck_recorder::takes::fake::FakeFile;
use deck_recorder::takes::{StageRect, VIEW_FILE};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, MouseButton, Pixels, Point,
    Role, TestAppContext, Window, point, px, size,
};
#[allow(unused_imports, reason = "each user needs a part of it")]
pub use playing::{Made, write, write_version};
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::recorder::RecorderPage;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, PlaybackSettings};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

pub const SCREENS: &[(&str, (u32, u32))] = &[
    ("Wide", (3440, 1440)),
    ("Left", (1920, 1080)),
    ("Right", (1920, 1080)),
];

pub fn split<'a>() -> Made<'a> {
    Made {
        videos: SCREENS,
        sounds: &["Microphone", "Music"],
        marks: &[2, 6],
        ..Made::default()
    }
}

/// The names in a folder.
pub fn names_in(folder: &Path) -> Vec<String> {
    let all = std::fs::read_dir(folder).unwrap();
    let all = all.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut all: Vec<_> = all.collect();
    all.sort();
    all
}

/// The page with made-up recordings.
pub struct Test {
    pub app: Headless,
    pub page: Entity<MediaPage>,
    pub window: AnyWindowHandle,
    pub folder: TempDir,
}

impl Test {
    /// Opens the list with these recordings, the first one being the newest.
    pub fn open(cx: &mut TestAppContext, recordings: &[(&str, Made<'_>)]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for (index, (name, made)) in recordings.iter().enumerate() {
            let created = 1_000_000 - index as u64;
            write(&folder.path().join("recordings").join(name), created, made);
        }
        Self::open_folder(cx, folder, |backends| backends)
    }

    pub fn open_folder(
        cx: &mut TestAppContext,
        folder: TempDir,
        change: impl FnOnce(Backends) -> Backends,
    ) -> Self {
        let mut app = Headless::prepare(folder.path()).unwrap();
        app.media.set_others(FakeFile {
            sounds: 1,
            ..FakeFile::video(1920, 1080)
        });
        let backends = change(app.backends());
        app.run(backends).unwrap();
        app.install(cx);
        let (page, window) = app.open_page::<MediaPage>(cx);
        cx.simulate_window_resize(window, size(px(1080.0), px(900.0)));
        let test = Self {
            app,
            page,
            window,
            folder,
        };
        settle(cx, "the list", |cx| {
            test.page
                .read_with(cx, |page, _| page.recording_titles().is_some())
        });
        test
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("recordings").join(name)
    }

    /// Answers the question what an export becomes: a file of this name in this folder.
    pub fn export_to(&self, cx: &mut TestAppContext, name: &str, folder: &Path) {
        // The first look at what can be written takes a moment.
        settle(cx, "the question", |cx| {
            self.act(cx, |_, _| {});
            self.has(cx, "export-form") && !self.has_label(cx, "Trying which encoders work\u{2026}")
        });
        self.act(cx, |window, cx| {
            window.press("ctrl-a", cx);
            window.input(name, cx);
        });
        self.click(cx, "choose-folder");
        let chosen = folder.to_owned();
        cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
        cx.run_until_parked();
        self.press(cx, &["enter"]);
        assert!(!self.has(cx, "export-form"));
    }

    /// Until nothing is exported any more.
    pub fn exported(&self, cx: &mut TestAppContext) {
        settle(cx, "the export", |cx| {
            self.act(cx, |_, _| {});
            !self.app.services.exports.is_busy()
        });
    }

    /// Where exports go in the tests.
    pub fn films(&self) -> PathBuf {
        let films = self.folder.path().join("films");
        std::fs::create_dir_all(&films).unwrap();
        films
    }

    /// Goes to another page.
    pub fn leave(&self, cx: &mut TestAppContext) {
        self.app.open_page::<RecorderPage>(cx);
        cx.run_until_parked();
    }

    /// Comes back to the page.
    pub fn come_back(&self, cx: &mut TestAppContext) {
        let (page, _) = self.app.open_page::<MediaPage>(cx);
        assert_eq!(page, self.page, "it was kept");
        cx.run_until_parked();
    }

    pub fn act(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App)) {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    pub fn click(&self, cx: &mut TestAppContext, id: &str) {
        self.act(cx, |window, cx| window.click(id.to_owned(), cx));
    }

    pub fn click_label(&self, cx: &mut TestAppContext, label: &str) {
        self.act(cx, |window, cx| {
            let all = window.elements().into_iter();
            // What is on top comes last.
            let found = all.rev().find(|element| element.label() == Some(label));
            let at = found
                .unwrap_or_else(|| panic!("no {label}"))
                .bounds()
                .center();
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    pub fn press(&self, cx: &mut TestAppContext, keys: &[&'static str]) {
        for key in keys {
            self.act(cx, |window, cx| window.press(key, cx));
        }
    }

    pub fn has(&self, cx: &mut TestAppContext, id: &str) -> bool {
        let mut found = false;
        self.act(cx, |window, _| {
            found = window.try_find(id.to_owned()).is_some();
        });
        found
    }

    pub fn has_label(&self, cx: &mut TestAppContext, label: &str) -> bool {
        let mut found = false;
        self.act(cx, |window, _| {
            let mut all = window.elements().into_iter();
            found = all.any(|element| element.label() == Some(label));
        });
        found
    }

    pub fn label(&self, cx: &mut TestAppContext, id: &str) -> String {
        let mut found = String::new();
        self.act(cx, |window, _| {
            let element = window.find(id.to_owned());
            found = element.label().unwrap_or_default().to_owned();
        });
        found
    }

    pub fn bounds(&self, cx: &mut TestAppContext, id: &str) -> Bounds<Pixels> {
        let mut found = Bounds::default();
        self.act(cx, |window, _| found = window.find(id.to_owned()).bounds());
        found
    }

    pub fn drag(&self, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>) {
        self.act(cx, |window, cx| {
            // Nothing snaps, so that places can be foretold.
            window.change_modifiers(Modifiers::alt(), cx);
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
            let half = point((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
            window.pointer_move(half, Some(MouseButton::Left), cx);
            window.pointer_move(to, Some(MouseButton::Left), cx);
            window.pointer_up(to, MouseButton::Left, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
    }

    pub fn right_click(&self, cx: &mut TestAppContext, at: Point<Pixels>) {
        self.act(cx, |window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Right, cx);
            window.pointer_up(at, MouseButton::Right, cx);
        });
        self.act(cx, |_, _| {});
    }

    pub fn center(&self, cx: &mut TestAppContext, id: &str) -> Point<Pixels> {
        self.bounds(cx, id).center()
    }

    /// The middle of a row in the list.
    pub fn row(&self, cx: &mut TestAppContext, index: usize) -> Point<Pixels> {
        let mut at = Point::default();
        self.act(cx, |window, _| {
            at = window.find_all("header")[index].bounds().center();
        });
        at
    }

    /// What the open menu offers.
    pub fn menu(&self, cx: &mut TestAppContext) -> Vec<String> {
        let mut found = Vec::new();
        self.act(cx, |window, _| {
            let all = window.elements().into_iter();
            let items = all.filter(|element| element.role() == Some(Role::MenuItem));
            found = items
                .filter_map(|item| Some(item.label()?.to_owned()))
                .collect();
        });
        found
    }

    pub fn shown(&self, cx: &TestAppContext) -> String {
        self.ask(cx, |player| player.folder_name())
    }

    pub fn player(&self, cx: &TestAppContext) -> Entity<RecordingPlayer> {
        self.page.read_with(cx, |page, _| {
            page.recording_player().expect("a player").clone()
        })
    }

    /// Gives the player the keyboard.
    pub fn give_keys(&self, cx: &mut TestAppContext) {
        let focus = self.ask(cx, RecordingPlayer::focus_handle);
        self.act(cx, |window, cx| focus.focus(window, cx));
    }

    pub fn click_first_row(&self, cx: &mut TestAppContext) {
        self.act(cx, |window, cx| {
            let row = window.find_all("header").remove(0).bounds().center();
            window.pointer_down(row, MouseButton::Left, cx);
            window.pointer_up(row, MouseButton::Left, cx);
        });
    }

    pub fn ask<R>(&self, cx: &TestAppContext, f: impl FnOnce(&RecordingPlayer) -> R) -> R {
        self.player(cx).read_with(cx, |player, _| f(player))
    }

    /// Until the first pictures of the chosen recording are there.
    pub fn wait(&self, cx: &mut TestAppContext) {
        settle(cx, "the first pictures", |cx| {
            self.act(cx, |_, _| {});
            self.page.read_with(cx, |page, cx| {
                let player = page.recording_player();
                player.is_some_and(|player| player.read(cx).has_pictures())
            })
        });
    }

    pub fn place(&self, cx: &mut TestAppContext, name: &str) -> StageRect {
        self.act(cx, |_, _| {});
        let places = self.ask(cx, RecordingPlayer::placed);
        let mut places = places.into_iter();
        places.find(|(other, _)| other == name).unwrap().1
    }

    pub fn names(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.act(cx, |_, _| {});
        let places = self.ask(cx, RecordingPlayer::placed);
        places.into_iter().map(|(name, _)| name).collect()
    }

    pub fn pick_layout(&self, cx: &mut TestAppContext, title: &str) {
        self.click(cx, "layout");
        self.click_label(cx, title);
    }

    /// Lets a change be saved.
    pub fn save(&self, cx: &TestAppContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        // It is written by a thread.
        let playback = &self.app.services.playback;
        assert!(playback.finish_views(None, Duration::from_secs(30)));
        cx.run_until_parked();
    }

    /// Opens the recording at this place in the list.
    pub fn choose(&self, cx: &mut TestAppContext, index: usize) {
        // Two that were made in the same minute have the same title.
        self.act(cx, |window, cx| {
            let row = window.find_all("header").remove(index).bounds().center();
            window.pointer_down(row, MouseButton::Left, cx);
            window.pointer_up(row, MouseButton::Left, cx);
        });
        self.wait(cx);
    }

    /// Reads the folders again, until there are so many recordings.
    pub fn look_again(&self, cx: &mut TestAppContext, count: usize) {
        self.page.update(cx, MediaPage::scan_recordings);
        settle(cx, "the list", |cx| {
            let titles = |page: &MediaPage| page.recording_titles().map(|all| all.len());
            self.page.read_with(cx, |page, _| titles(page)) == Some(count)
        });
        self.act(cx, |_, _| {});
    }

    pub fn fills_screen(&self, cx: &mut TestAppContext) -> bool {
        let mut fills = false;
        self.act(cx, |window, _| fills = window.is_fullscreen());
        fills
    }

    pub fn saved_view(&self, name: &str) -> Value {
        let text = std::fs::read_to_string(self.path(name).join(VIEW_FILE)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// Whether M or the button has muted the player.
    pub fn is_muted(&self, cx: &mut TestAppContext) -> bool {
        self.player(cx).update(cx, |player, _| player.save());
        let settings: PlaybackSettings = self.app.services.settings.get();
        settings.is_muted
    }

    pub fn position(&self, cx: &TestAppContext) -> Duration {
        self.ask(cx, RecordingPlayer::position)
    }

    pub fn at(&self, cx: &mut TestAppContext, millis: u64) {
        let wanted = Duration::from_millis(millis);
        settle(cx, &format!("{wanted:?}"), |cx| {
            self.position(cx).abs_diff(wanted) < Duration::from_millis(20)
        });
    }

    pub fn preview(&self, cx: &TestAppContext, name: &str) -> Option<Result<usize, &'static str>> {
        let path = self.path(name);
        self.page
            .read_with(cx, |page, cx| page.preview_of(&path, cx))
    }
}
