//! Recognizing a song in the application: the question, the window, the result, the notifications, the
//! history and the settings about it. Shazam, the sound and the covers are pretended; nobody is asked for
//! a song.

#[path = "support/menu.rs"]
mod menu;

use deck_core::command::Invocation;
use deck_core::media::SourceKind;
use deck_core::shortcut::Shortcut;
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{Answer, History, ServiceError, Song, SongSettings, SoundError, Stage, fake};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, Window, point, px, size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::pages::songs::SongsPage;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{
    Backends, Condition, OnConflict, RECOGNIZE, RECOGNIZE_QUIETLY, Request, STOP_LISTENING,
    ServiceId, SongState,
};
use rizzy_deck::shell::{MainWindow, PretendLayers};
use rizzy_deck::songs::SongView;
use serde_json::json;
use std::time::Duration;

/// Longer than the bar takes to become the card.
const ANIMATION: Duration = Duration::from_millis(400);
const BAR: (f32, f32) = (440.0, 126.0);
const CARD: (f32, f32) = (520.0, 344.0);

const PICTURE: &str = "https://images.example.com/paper-boats/400x400cc.jpg";

struct Test<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    folder: tempfile::TempDir,
}

type Shown = (Entity<SongView>, AnyWindowHandle);

impl<'a> Test<'a> {
    /// The user has said yes, and Shazam knows the song that plays.
    fn new(cx: &'a mut TestAppContext) -> Self {
        let stage = Self::unasked(cx);
        stage.set(|songs| songs.answer(QUESTION_VERSION, true));
        stage
    }

    fn unasked(cx: &'a mut TestAppContext) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), cx)
    }

    /// With what a run before has left there.
    fn start_in(folder: tempfile::TempDir, cx: &'a mut TestAppContext) -> Self {
        let app = Headless::start(folder.path()).unwrap();
        app.songs.know(fake::song());
        app.install(cx);
        Self { cx, app, folder }
    }

    fn set(&self, change: impl FnOnce(&mut SongSettings)) {
        self.app.services.settings.update(change).unwrap();
    }

    fn settings(&self) -> SongSettings {
        self.app.services.settings.get()
    }

    /// Runs a command, as the palette, a shortcut and a macro do.
    fn run(&self, id: &str) {
        self.run_with(id, json!(null));
    }

    fn run_with(&self, id: &str, args: serde_json::Value) {
        let commands = &self.app.services.commands;
        commands.invoke(&Invocation::with_args(id, args)).unwrap();
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        settle(self.cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            done(cx)
        });
    }

    fn window(&mut self) -> Shown {
        self.until("the window", |cx| shown(cx).is_some());
        let (view, window) = shown(self.cx).unwrap();
        // The first change is that it gets the keyboard.
        self.act(window, |window, _| window.activate_window());
        (view, window)
    }

    /// The window once it shows something like this.
    fn window_with(&mut self, what: &str, is: impl Fn(&SongState) -> bool) -> AnyWindowHandle {
        let (view, window) = self.window();
        self.until(what, |cx| view.read_with(cx, |view, _| is(view.state())));
        window
    }

    fn found(&mut self) -> AnyWindowHandle {
        let window = self.window_with("the song", |state| matches!(state, SongState::Found(_)));
        self.pass(ANIMATION);
        self.act(window, |_, _| {});
        window
    }

    /// Lets time pass for what is drawn.
    fn pass(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }

    /// The desktop closes the window, for example with its screen. That is no action of the user.
    fn lose(&mut self, window: AnyWindowHandle) {
        self.act(window, |window, _| window.remove_window());
        self.gone();
    }

    /// The place of an element.
    fn bounds(&mut self, window: AnyWindowHandle, id: &'static str) -> Bounds<Pixels> {
        self.act(window, |window, _| window.find(id).bounds())
    }

    /// The size of the window. It has no shadow here.
    fn size(&mut self, window: AnyWindowHandle) -> (f32, f32) {
        let size = self.act(window, |window, _| window.viewport_size());
        (size.width.into(), size.height.into())
    }

    /// Waits until the window is gone.
    fn gone(&mut self) {
        self.until("the window closing", |cx| shown(cx).is_none());
    }

    fn state(&self) -> SongState {
        self.app.services.songs.state()
    }

    fn act<T>(
        &mut self,
        window: AnyWindowHandle,
        act: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        // It may ask for another size in the first frame.
        self.draw(window);
        let result = self.cx.update_window(window, |_, window, cx| {
            // The desktop would tell of a new size by itself.
            window.bounds_changed(cx);
            window.render_frame(cx);
            act(window, cx)
        });
        self.draw(window);
        self.cx.run_until_parked();
        result.unwrap()
    }

    /// Draws a frame, unless the window has closed.
    fn draw(&mut self, window: AnyWindowHandle) {
        let _ = (self.cx).update_window(window, |_, window, cx| window.render_frame(cx));
    }

    fn press(&mut self, window: AnyWindowHandle, key: &str) {
        self.act(window, |window, cx| window.press(key, cx));
    }

    fn click(&mut self, window: AnyWindowHandle, id: &'static str) {
        self.act(window, |window, cx| window.click(id, cx));
    }

    /// What an element says.
    fn label(&mut self, window: AnyWindowHandle, id: impl Into<ElementId>) -> Option<String> {
        self.act(window, |window, _| {
            let found = window.try_find(id)?;
            found.label().map(str::to_owned)
        })
    }

    /// The notifications of the system so far, as title and body.
    fn told(&mut self) -> Vec<(String, String)> {
        let shown = self.cx.shown_system_notifications().into_iter();
        shown
            .map(|notice| (notice.title.to_string(), notice.body.to_string()))
            .collect()
    }

    fn is_told(&mut self, title: &str) -> String {
        let mut body = None;
        self.until(title, |cx| {
            let shown = cx.shown_system_notifications();
            let notice = shown.iter().find(|notice| notice.title == title);
            body = notice.map(|notice| notice.body.to_string());
            body.is_some()
        });
        body.unwrap()
    }

    /// Waits until this many songs are in the history, which is a moment after the result.
    fn remembers(&mut self, count: usize) {
        let songs = self.app.services.songs.clone();
        self.until("the history", |_| songs.history().len() == count);
    }

    /// The history on the disk.
    fn history(&self) -> History {
        let folder = self.folder.path();
        let paths = deck_core::paths::Paths::with_root(folder);
        let opened = History::open(paths.data_dir.join("songs"), true, 500);
        assert!(opened.error.is_none() && opened.set_aside.is_none());
        opened.history
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard()?.text()
    }
}

fn shown(cx: &mut TestAppContext) -> Option<Shown> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<SongView>().ok()?, window))
    })
}

fn title(cx: &TestAppContext, view: &Entity<SongView>) -> Option<String> {
    view.read_with(cx, |view, _| match view.state() {
        SongState::Found(song) => Some(song.title.clone()),
        _ => None,
    })
}

#[gpui_kit::test]
fn nothing_is_recorded_or_sent_before_the_yes(cx: &mut TestAppContext) {
    let mut stage = Test::unasked(cx);
    stage.run(RECOGNIZE);
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    let text = stage.label(window, "song-question").unwrap();
    for word in ["Apple", "IP address", "cover", "a call", "terms"] {
        assert!(text.contains(word), "{word}: {text}");
    }
    let heading = stage.label(window, "song-heading").unwrap();
    assert_eq!(heading, "Recognize songs with Shazam?");
    // An Enter that was meant for something else is no answer.
    for key in ["enter", "space", mod_key!("r")] {
        stage.press(window, key);
    }
    assert_eq!(stage.state(), SongState::Question);
    assert!(stage.app.songs.opened().is_empty());
    assert_eq!(stage.settings().accepted, None);

    stage.click(window, "song-allow");
    assert!(stage.settings().is_accepted(QUESTION_VERSION));
    let (view, _) = stage.window();
    stage.until("the song", |cx| title(cx, &view).is_some());
    assert_eq!(stage.app.songs.asked(), 1);
    assert!(!stage.app.songs.is_listening());

    // Only once.
    stage.press(window, "escape");
    stage.gone();
    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    stage.found();
}

#[gpui_kit::test]
fn a_no_holds_until_the_user_asks_again(cx: &mut TestAppContext) {
    let mut stage = Test::unasked(cx);
    // Closing it is no answer, so also the quiet command asks once more.
    for how in ["escape", "button"] {
        stage.run(RECOGNIZE_QUIETLY);
        let window = stage.window_with("the question", |state| *state == SongState::Question);
        match how {
            "escape" => stage.press(window, "escape"),
            _ => stage.click(window, "song-close"),
        }
        stage.gone();
        assert_eq!(
            (stage.state(), stage.settings().declined),
            (SongState::Idle, None)
        );
    }
    stage.run(RECOGNIZE_QUIETLY);
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    stage.click(window, "song-refuse");
    stage.gone();
    assert!(stage.settings().is_declined(QUESTION_VERSION));

    // A macro is told, and does not ask any more.
    stage.run(RECOGNIZE_QUIETLY);
    let body = stage.is_told("Recognizing songs is not allowed");
    assert!(body.contains("Settings"), "{body}");
    assert!(shown(stage.cx).is_none());

    // Whoever wants the window is asked again, also right after it was closed.
    stage.run(RECOGNIZE);
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    stage.press(window, "escape");
    stage.run(RECOGNIZE);
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    assert!(stage.app.songs.opened().is_empty());
    stage.click(window, "song-allow");
    stage.found();
    assert_eq!(stage.settings().declined, None);
}

#[gpui_kit::test]
fn a_quiet_command_goes_on_without_the_window_after_the_yes(cx: &mut TestAppContext) {
    let mut stage = Test::unasked(cx);
    stage.run(RECOGNIZE_QUIETLY);
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    stage.click(window, "song-allow");
    stage.gone();
    stage.is_told("Paper Boats (feat. Nobody)");
}

#[gpui_kit::test]
fn the_song_is_shown_with_everything_about_it(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let red = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 0, 0]));
    let mut file = std::io::Cursor::new(Vec::new());
    red.write_to(&mut file, image::ImageFormat::Jpeg).unwrap();
    stage.app.songs.put_picture(file.into_inner());
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    let status = stage.label(window, "song-status").unwrap();
    assert_eq!(status, "Asking Shazam\u{2026}");
    assert!(stage.app.songs.fetched().is_empty());
    assert!(stage.app.songs.is_listening());
    drop(gate);
    let window = stage.found();
    assert_eq!(
        stage.label(window, "song-found").unwrap(),
        "Paper Boats (feat. Nobody), The Example & Nobody, Paper Boats - Single \u{b7} 2026"
    );
    assert_eq!(
        stage.label(window, "song-message").as_deref(),
        Some("Found by Shazam")
    );
    let mut cover = None;
    for _ in 0..200 {
        cover = stage.label(window, "song-cover");
        if cover.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(cover.as_deref(), Some("Cover of Paper Boats - Single"));
    assert_eq!(
        stage.app.songs.fetched(),
        [PICTURE],
        "only what the answer named"
    );
    for id in ["song-open-spotify", "song-open-deezer"] {
        assert!(stage.label(window, id).unwrap().starts_with("Open in "));
    }
    assert!(
        stage.label(window, "song-open-tidal").is_none(),
        "it is off"
    );

    stage.remembers(1);
    let history = stage.history();
    let [entry] = history.entries() else {
        panic!("{} entries", history.entries().len());
    };
    assert!(entry.song == fake::song() && entry.source == SourceKind::SystemAudio);
    assert!(stage.told().is_empty(), "the user saw it");
}

#[gpui_kit::test]
fn a_song_without_a_cover_is_still_a_song(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.run(RECOGNIZE);
    let window = stage.found();
    let songs = stage.app.songs.clone();
    stage.act(window, |_, _| {});
    stage.until("the server being asked", |_| songs.fetched() == [PICTURE]);
    assert!(stage.label(window, "song-found").is_some());
    assert!(stage.label(window, "song-cover").is_none());

    // One of which only the title and the artist are known.
    let bare = Song::new("Bare", "Somebody");
    stage.app.songs.know(bare);
    stage.press(window, mod_key!("r"));
    let (view, _) = stage.window();
    stage.until("the other song", |cx| {
        title(cx, &view).as_deref() == Some("Bare")
    });
    let label = stage.label(window, "song-found").unwrap();
    assert_eq!(label, "Bare, Somebody");
}

#[gpui_kit::test]
fn the_song_opens_and_is_copied(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.run(RECOGNIZE);
    let window = stage.found();
    stage.press(window, mod_key!("c"));
    assert_eq!(
        stage.clipboard().as_deref(),
        Some("The Example & Nobody - Paper Boats (feat. Nobody)")
    );
    let said = stage.label(window, "song-message");
    assert_eq!(said.as_deref(), Some("Copied artist and title"));
    stage.press(window, mod_key!("shift-c"));
    let spotify = "https://open.spotify.com/search/The%20Example%20%26%20Nobody%20Paper%20Boats";
    assert_eq!(stage.clipboard().as_deref(), Some(spotify));

    stage.press(window, "enter");
    stage.gone();
    assert_eq!(stage.app.opened.list(), [spotify]);
    let songs = stage.app.services.songs.clone();
    stage.until("the song being forgotten", |_| {
        songs.state() == SongState::Idle
    });

    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    let window = stage.found();
    stage.click(window, "song-open-apple-music");
    stage.gone();
    let opened = stage.app.opened.list();
    assert_eq!(opened[1], "https://music.apple.com/song/1900000001");

    // A browser that does not start leaves the song there, and says so without the address.
    stage.app.opened.refuse();
    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    let window = stage.found();
    stage.press(window, "enter");
    let mut problem = String::new();
    for _ in 0..200 {
        problem = stage.label(window, "song-message").unwrap();
        if problem.starts_with("The song could not be opened") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        problem.starts_with("The song could not be opened"),
        "{problem}"
    );
    assert!(!problem.contains("spotify"), "{problem}");
}

#[gpui_kit::test]
fn the_menu_has_the_same_from_the_mouse_and_the_keys(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.set(|songs| {
        for id in ["youtube", "youtube-music", "apple-music", "deezer"] {
            songs.switch(id, false);
        }
        songs.make_default("soundcloud");
    });
    stage.run(RECOGNIZE);
    let window = stage.found();
    let expected = [
        "Open in SoundCloud",
        "Open in Spotify",
        "Copy Artist and Title",
        "Copy Link",
        "Listen Again",
        "Music Providers\u{2026}",
    ];
    let menus = Menus(window);
    menus.check(stage.cx, "song-found", &expected);
    menus.check_keys(stage.cx, &expected);
    menus.press(stage.cx, mod_key!("k"));
    assert_eq!(menus.items(stage.cx), expected);
    menus.press(stage.cx, "escape");
    stage.click(window, "song-actions");
    assert_eq!(menus.items(stage.cx), expected);
    menus.choose(stage.cx, "Open in Spotify");
    stage.gone();
    assert!(stage.app.opened.list()[0].starts_with("https://open.spotify.com/"));
}

#[gpui_kit::test]
fn escape_and_the_command_end_the_listening(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    for how in ["escape", "button", "command"] {
        stage.app.songs.take_time(true);
        stage.run(RECOGNIZE);
        let listens = |state: &SongState| *state == SongState::Running(Stage::Listening);
        let window = stage.window_with("listening", listens);
        let status = stage.label(window, "song-status").unwrap();
        assert_eq!(status, "Listening to what you hear\u{2026}");
        assert!(stage.app.songs.is_listening());
        match how {
            "escape" => stage.press(window, "escape"),
            "button" => stage.click(window, "song-close"),
            _ => stage.run(STOP_LISTENING),
        }
        stage.gone();
        let songs = stage.app.songs.clone();
        stage.until("the source closing", |_| !songs.is_listening());
        assert_eq!(stage.state(), SongState::Idle);
    }
    assert_eq!(stage.app.songs.asked(), 0);
    assert!(stage.told().is_empty() && stage.history().entries().is_empty());
}

#[gpui_kit::test]
fn an_answer_after_the_end_is_dropped(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    stage.press(window, "escape");
    stage.gone();
    drop(gate);
    std::thread::sleep(Duration::from_millis(200));
    stage.cx.run_until_parked();
    assert_eq!(stage.state(), SongState::Idle);
    assert!(stage.told().is_empty() && stage.history().entries().is_empty());
}

#[gpui_kit::test]
fn a_result_without_the_window_is_a_notification(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    stage.lose(window);
    assert_eq!(
        stage.state(),
        SongState::Running(Stage::Asking),
        "it goes on"
    );
    // Again: the window is back, and nothing begins anew.
    stage.run(RECOGNIZE);
    let window = stage.window_with("asking", asks);
    stage.lose(window);
    assert_eq!(stage.app.songs.opened().len(), 1);
    drop(gate);
    let body = stage.is_told("Paper Boats (feat. Nobody)");
    assert_eq!(
        body,
        "The Example & Nobody\nPaper Boats - Single \u{b7} 2026"
    );
    stage.remembers(1);
    assert_eq!(stage.history().entries().len(), 1);
    assert_eq!(stage.state(), SongState::Idle, "it was told");
    assert!(shown(stage.cx).is_none());
}

#[gpui_kit::test]
fn the_window_stays_when_the_user_goes_elsewhere(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    stage.pass(Duration::from_secs(5));
    assert!(shown(stage.cx).is_some());
    assert_eq!(stage.state(), SongState::Running(Stage::Asking));

    // Another popup has the keyboard to itself, and closes as ever.
    stage.app.services.request(Request::ShowPalette);
    let is_palette = |cx: &mut TestAppContext| cx.windows().len() == 2;
    stage.until("the palette", is_palette);
    stage.app.services.request(Request::HidePalette);
    stage.until("the palette closing", |cx| cx.windows().len() == 1);
    assert!(shown(stage.cx).is_some());

    // The result is there, without a notification and without taking the keyboard.
    drop(gate);
    let (view, _) = shown(stage.cx).unwrap();
    stage.until("the song", |cx| title(cx, &view).is_some());
    stage.pass(ANIMATION);
    let is_active = |stage: &mut Test| stage.act(window, |window, _| window.is_window_active());
    assert!(!is_active(&mut stage));
    assert!(stage.label(window, "song-found").is_some());
    assert!(stage.told().is_empty());

    // Another program and back.
    stage.act(window, |window, _| window.activate_window());
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    stage.act(window, |window, _| window.activate_window());
    assert!(is_active(&mut stage));
    stage.press(window, "escape");
    stage.gone();
    assert_eq!(stage.state(), SongState::Idle);
}

#[gpui_kit::test]
fn the_bar_says_what_goes_on_and_shows_how_loud_it_is(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.take_time(true);
    stage.run(RECOGNIZE);
    let listens = |state: &SongState| *state == SongState::Running(Stage::Listening);
    let window = stage.window_with("listening", listens);
    assert_eq!(stage.size(window), BAR);
    // A window that opens later says at once what goes on.
    stage.lose(window);
    stage.run(RECOGNIZE);
    let window = stage.window_with("listening", listens);
    let status = stage.label(window, "song-status").unwrap();
    assert!(status.starts_with("Listening"), "{status}");

    // One line, and the sound below it from side to side.
    let line = ["song-disk", "song-status", "song-source", "song-close"];
    let line = line.map(|id| stage.bounds(window, id));
    for pair in line.windows(2) {
        assert!(pair[0].right() <= pair[1].left(), "{pair:?}");
        assert!(
            (pair[0].center().y - pair[1].center().y).abs() < px(1.0),
            "{pair:?}"
        );
    }
    let levels = stage.bounds(window, "song-levels");
    assert!(line.iter().all(|it| it.bottom() < levels.top()));
    assert_eq!(
        (levels.left(), levels.right()),
        (px(12.0), px(BAR.0 - 12.0))
    );
    assert_eq!(levels.bottom(), px(BAR.1 - 12.0));

    let gate = stage.app.songs.hold();
    stage.app.songs.take_time(false);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    stage.window_with("asking", asks);
    let status = stage.label(window, "song-status");
    assert_eq!(status.as_deref(), Some("Asking Shazam\u{2026}"));
    drop(gate);
    stage.found();

    // The fingerprint is sent again without listening, after the pause between two requests.
    let song = Ok(Answer::Song(Box::new(fake::song())));
    stage.app.songs.advance(Duration::from_secs(60));
    stage.app.songs.answer([Err(ServiceError::Timeout), song]);
    stage.press(window, mod_key!("r"));
    stage.window_with("the error", |state| {
        matches!(state, SongState::Failed { .. })
    });
    stage.app.songs.take_time(true);
    stage.press(window, "enter");
    let waits = |state: &SongState| *state == SongState::Running(Stage::Waiting);
    stage.window_with("waiting", waits);
    let status = stage.label(window, "song-status").unwrap();
    assert_eq!(status, "Waiting to ask again\u{2026}");
}

#[gpui_kit::test]
fn the_bar_grows_into_the_card_and_the_disk_into_the_cover(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.put_picture(red_picture());
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    assert_eq!(stage.size(window), BAR);
    let disk = stage.bounds(window, "song-disk");
    drop(gate);
    // Without the clock, which `until` moves.
    let (view, _) = shown(stage.cx).unwrap();
    for _ in 0..500 {
        stage.cx.run_until_parked();
        if title(stage.cx, &view).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let begin = stage.bounds(window, "song-disk");
    assert_eq!(begin, disk, "it begins where the disk was");
    stage.pass(Duration::from_millis(60));
    let middle = stage.bounds(window, "song-disk");
    let (width, height) = stage.size(window);
    assert!(width > BAR.0 && width < CARD.0, "{width}");
    assert!(height > BAR.1 && height < CARD.1, "{height}");
    stage.pass(ANIMATION);
    assert_eq!(stage.size(window), CARD);
    let songs = stage.app.songs.clone();
    stage.drawn_until(window, || songs.fetched().len() == 1);
    for _ in 0..200 {
        if stage.label(window, "song-cover").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let cover = stage.bounds(window, "song-cover");
    assert_eq!(cover.size, size(px(120.0), px(120.0)));
    assert!(middle.size.width > disk.size.width && middle.size.width < cover.size.width);
    assert!(middle.top() > disk.top() && middle.top() < cover.top());
    let disk = stage.act(window, |window, _| window.try_find("song-disk").is_some());
    assert!(!disk, "the cover is in its place");

    // And back, turning around on the way.
    let gate = stage.app.songs.hold();
    stage.app.songs.advance(Duration::from_secs(60));
    stage.press(window, mod_key!("r"));
    let back = stage.bounds(window, "song-disk");
    assert_eq!(back, cover);
    stage.pass(ANIMATION);
    assert_eq!(stage.size(window), BAR);
    assert_eq!(stage.bounds(window, "song-disk"), begin);
    drop(gate);
}

#[gpui_kit::test]
fn what_is_drawn_waits_for_the_window_to_be_larger(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    let bar = stage.bounds(window, "song-disk");
    drop(gate);
    let (view, _) = shown(stage.cx).unwrap();
    for _ in 0..500 {
        stage.cx.run_until_parked();
        if title(stage.cx, &view).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    stage.pass(Duration::from_millis(60));
    // The desktop has not made the window larger yet, and the disk must not leave it.
    let first = (stage.cx)
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("song-disk").bounds()
        })
        .unwrap();
    assert_eq!(first, bar);
    let then = stage.bounds(window, "song-disk");
    assert!(then.size.width > bar.size.width, "{then:?}");
    stage.pass(ANIMATION);
    assert_eq!(stage.size(window), CARD);
}

#[gpui_kit::test]
fn with_less_motion_the_card_is_there_at_once(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.cx.update(|cx| cx.set_reduce_motion(true));
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    assert_eq!(stage.size(window), BAR);
    let frames = |stage: &mut Test| {
        stage.act(window, |_, _| {});
        let next = |window: &mut Window, cx: &mut App| window.simulate_next_frame(cx);
        (stage.cx).update_window(window, |_, window, cx| next(window, cx))
    };
    assert_eq!(frames(&mut stage).unwrap(), 0, "nothing turns");
    drop(gate);
    let (view, _) = shown(stage.cx).unwrap();
    for _ in 0..500 {
        stage.cx.run_until_parked();
        if title(stage.cx, &view).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // No time has passed.
    assert_eq!(stage.size(window), CARD);
    let disk = stage.act(window, |window, _| window.try_find("song-disk").is_some());
    assert!(!disk);
    assert_eq!(frames(&mut stage).unwrap(), 0);
}

#[gpui_kit::test]
fn the_quiet_command_opens_no_window_and_ends_itself(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.answer([]);
    stage.run(RECOGNIZE_QUIETLY);
    let body = stage.is_told("No song found");
    assert!(body.contains("less talking"));
    assert!(shown(stage.cx).is_none());
    assert_eq!(stage.app.songs.asked(), 2, "with a little more sound");

    stage.app.songs.silence(true);
    stage.run(RECOGNIZE_QUIETLY);
    let body = stage.is_told("The song was not recognized");
    assert_eq!(body, "Nothing is playing. No request was sent.");
    assert_eq!(stage.app.songs.asked(), 2);

    stage.app.songs.take_time(true);
    stage.app.songs.silence(false);
    stage.run(RECOGNIZE_QUIETLY);
    let songs = stage.app.songs.clone();
    stage.until("listening", |_| songs.is_listening());
    stage.run(RECOGNIZE_QUIETLY);
    stage.is_told("Stopped listening");
    stage.until("the source closing", |_| !songs.is_listening());
    assert_eq!(stage.state(), SongState::Idle);
}

#[gpui_kit::test]
fn a_shortcut_of_the_user_recognizes_a_song(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let shortcuts = stage.app.services.shortcuts.clone();
    let command = stage.app.services.commands.get(RECOGNIZE).unwrap();
    assert_eq!(
        command.default_shortcut, None,
        "none until the user gives one"
    );
    let keys: Shortcut = "Ctrl+Alt+F8".parse().unwrap();
    (shortcuts.bind(&RECOGNIZE.into(), Some(keys), OnConflict::Refuse)).unwrap();
    let is_bound = |bound: &[deck_hotkeys::HotkeySpec]| bound.iter().any(|it| it.shortcut == keys);
    assert!(stage.app.keys.wait_for(is_bound));
    stage.app.keys.press("command:songs.recognize");
    stage.found();
}

#[gpui_kit::test]
fn each_error_has_its_words_and_what_helps(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let changed = ServiceError::Changed("it is not JSON".into());
    let offline = ServiceError::Offline("x".into());
    let refused = ServiceError::Refused { status: 403 };
    let cases = [
        (
            offline,
            "Shazam cannot be reached. Check your connection.",
            Some("Try Again"),
        ),
        (
            refused,
            "Shazam refused the request (403). Its unofficial interface may have changed.",
            Some("Open Diagnostics"),
        ),
        (changed, "could not be read", Some("Open Diagnostics")),
        (
            ServiceError::TooMany {
                retry_after: Some(Duration::from_secs(120)),
            },
            "Shazam takes no more requests from your network for now. Try again after ",
            None,
        ),
    ];
    for (error, words, button) in cases {
        stage.app.songs.advance(Duration::from_secs(60));
        stage.app.songs.answer([Err(error)]);
        stage.run(RECOGNIZE);
        let fails = |state: &SongState| matches!(state, SongState::Failed { .. });
        let window = stage.window_with("the error", fails);
        let said = stage.label(window, "song-nothing").unwrap();
        assert!(said.contains(words), "{said}");
        assert_eq!(stage.label(window, "song-primary").as_deref(), button);
        stage.press(window, "escape");
        stage.gone();
    }
    // It is on the page Diagnostics as well, until Shazam answers again.
    let report = stage.app.services.report(ServiceId::Songs);
    assert_eq!(report.condition, Condition::Limited, "{report:?}");
    // The pause holds, and says so without listening.
    let opened = stage.app.songs.opened().len();
    stage.run(RECOGNIZE);
    let fails = |state: &SongState| matches!(state, SongState::Failed { .. });
    let window = stage.window_with("the pause", fails);
    stage.press(window, "enter");
    assert_eq!(stage.app.songs.opened().len(), opened);
    stage.press(window, "escape");
    stage.gone();

    stage.app.songs.advance(Duration::from_secs(121));
    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    stage.found();
    let report = stage.app.services.report(ServiceId::Songs);
    assert_eq!(report.condition, Condition::Working, "{report:?}");
}

#[gpui_kit::test]
fn try_again_sends_the_same_without_listening(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let song = Ok(Answer::Song(Box::new(fake::song())));
    stage.app.songs.answer([Err(ServiceError::Timeout), song]);
    stage.run(RECOGNIZE);
    let fails = |state: &SongState| matches!(state, SongState::Failed { .. });
    let window = stage.window_with("the error", fails);
    assert_eq!(stage.app.songs.asked(), 1);
    assert_eq!(
        stage.label(window, "song-second").as_deref(),
        Some("Listen Again")
    );
    stage.press(window, "enter");
    stage.found();
    assert_eq!(stage.app.songs.opened().len(), 1);
    assert_eq!(stage.app.songs.asked(), 2);
}

#[gpui_kit::test]
fn another_source_is_only_for_this_time(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gone = SoundError::Gone("firefox is not playing now".into());
    stage.app.songs.refuse(Some(gone));
    stage.run_with(RECOGNIZE, json!({"source": "mixer:app:firefox"}));
    let fails = |state: &SongState| matches!(state, SongState::Failed { .. });
    let window = stage.window_with("the error", fails);
    let said = stage.label(window, "song-nothing").unwrap();
    assert!(said.ends_with("Firefox is not playing now."), "{said}");
    assert_eq!(
        stage.label(window, "song-source").as_deref(),
        Some("Listen to: firefox")
    );
    stage.app.songs.refuse(None);
    stage.click(window, "song-source");
    // The first in the list is everything.
    stage.press(window, "enter");
    stage.found();
    assert_eq!(stage.app.songs.opened(), ["mixer:app:firefox", ""]);
    assert_eq!(stage.settings().source, "");

    let commands = &stage.app.services.commands;
    let wrong = Invocation::with_args(RECOGNIZE, json!({"microphone": true}));
    assert!(commands.invoke(&wrong).is_err());
}

#[gpui_kit::test]
fn the_history_follows_its_settings(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.run(RECOGNIZE);
    let window = stage.found();
    stage.press(window, "escape");
    stage.gone();
    stage.remembers(1);
    let paths = deck_core::paths::Paths::with_root(stage.folder.path());
    let file = paths.data_dir.join("songs/history.json");
    assert!(file.exists());
    stage.set(|songs| songs.keep_history = false);
    stage.until("the file going", |_| !file.exists());
    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    stage.found();
    std::thread::sleep(Duration::from_millis(100));
    assert!(!file.exists() && !paths.data_dir.join("songs/covers").exists());
}

#[gpui_kit::test]
fn the_yes_can_be_given_and_taken_back_in_the_settings(cx: &mut TestAppContext) {
    let mut stage = Test::unasked(cx);
    let settings = stage
        .cx
        .open_window(size(px(1000.0), px(1200.0)), |window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            page.update(cx, |page, cx| page.show_section("songs", window, cx));
            Root::new(page, window, cx)
        });
    stage.cx.run_until_parked();
    let settings: AnyWindowHandle = settings.into();
    let state = stage.label(settings, "song-service-state").unwrap();
    assert!(state.ends_with("Not allowed"), "{state}");
    let credits = [0usize, 1].map(|part| stage.label(settings, ("song-credits", part)).unwrap());
    assert_eq!(credits.join("\n\n"), deck_songs::NOTICE_SUMMARY);
    // This is a checkout.
    let place = stage.label(settings, "song-notice").unwrap();
    assert_eq!(place, format!("Full notice: {}", deck_songs::NOTICE_FILE));
    stage.click(settings, "song-notice-folder");
    let opened = stage.app.opened.clone();
    stage.until("the folder", |_| !opened.list().is_empty());
    let folder = opened.list().remove(0);
    let notice = std::fs::read_to_string(std::path::Path::new(&folder).join("NOTICE.txt"));
    assert_eq!(notice.unwrap(), deck_songs::NOTICE);
    stage.click(settings, "song-service");
    let window = stage.window_with("the question", |state| *state == SongState::Question);
    stage.click(window, "song-allow");
    stage.gone();
    assert!(stage.settings().is_accepted(QUESTION_VERSION));
    assert!(
        stage.app.songs.opened().is_empty(),
        "nobody asked for a song"
    );

    // Taking it back ends what runs.
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE_QUIETLY);
    let songs = stage.app.songs.clone();
    stage.until("asking", |_| songs.asked() == 1);
    let state = stage.label(settings, "song-service-state").unwrap();
    assert!(state.ends_with("Allowed") && !state.ends_with("Not allowed"));
    stage.click(settings, "song-service");
    let service = stage.app.services.songs.clone();
    stage.until("the end", |_| service.state() == SongState::Idle);
    drop(gate);
    assert!(stage.settings().is_declined(QUESTION_VERSION));
    assert_eq!(
        stage.app.services.report(ServiceId::Songs).condition,
        Condition::Off
    );
    assert!(stage.told().is_empty());
}

#[gpui_kit::test]
fn the_source_is_chosen_in_the_settings(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let settings = stage
        .cx
        .open_window(size(px(1000.0), px(1200.0)), |window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            page.update(cx, |page, cx| page.show_section("songs", window, cx));
            Root::new(page, window, cx)
        });
    stage.cx.run_until_parked();
    let settings: AnyWindowHandle = settings.into();
    stage.click(settings, "song-source");
    let audio = stage.app.services.audio.clone();
    let source = audio.listen_sources().remove(0);
    let name = source.name.clone();
    // The list arrives a moment later.
    let mut found = false;
    for _ in 0..200 {
        found = stage.act(settings, |window, _| {
            let all = gpui_kit::base::test_support::snapshots(window);
            all.iter()
                .any(|it| it.label().is_some_and(|label| label.contains(&name)))
        });
        if found {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(found, "{name} is offered");
    stage.press(settings, "down");
    stage.press(settings, "enter");
    assert_eq!(stage.settings().source, source.id.as_str());
    let label = stage.label(settings, "song-source").unwrap();
    assert_eq!(label, format!("Listen to: {name}"));
    stage.run(RECOGNIZE);
    stage.found();
    assert_eq!(stage.app.songs.opened(), [source.id.as_str()]);
    let history = stage.history();
    assert_eq!(history.entries()[0].source, source.kind);
}

#[gpui_kit::test]
fn without_a_sound_output_it_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut backends = app.backends();
    // The sources as they are opened in the application, on a computer without any device.
    let songs = backends.songs.as_mut().unwrap();
    songs.listen = None;
    // The audio engine takes its time.
    songs.clock = None;
    app.run(backends).unwrap();
    app.install(cx);
    let mut stage = Test { cx, app, folder };
    stage.set(|songs| songs.answer(QUESTION_VERSION, true));
    stage.run(RECOGNIZE);
    let fails = |state: &SongState| matches!(state, SongState::Failed { .. });
    let window = stage.window_with("the error", fails);
    let said = stage.label(window, "song-nothing").unwrap();
    assert!(said.contains("There is no sound output."), "{said}");
}

#[gpui_kit::test]
fn without_a_service_there_are_no_commands(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let backends = Backends {
        songs: None,
        ..app.backends()
    };
    app.run(backends).unwrap();
    app.install(cx);
    for id in [RECOGNIZE, RECOGNIZE_QUIETLY, STOP_LISTENING] {
        assert!(app.services.commands.get(id).is_none(), "{id}");
    }
    app.services.request(Request::HideAll);
    cx.run_until_parked();
}

// The page Songs.

impl Test<'_> {
    /// The main window at the page, with the keyboard.
    fn page(&mut self) -> (Entity<SongsPage>, AnyWindowHandle) {
        self.app.services.request(Request::OpenPage("songs".into()));
        self.until("the page", |cx| songs_page(cx).is_some());
        let (page, window) = songs_page(self.cx).unwrap();
        self.act(window, |window, _| window.activate_window());
        (page, window)
    }

    /// Puts songs into the history, the last one on top.
    fn heard(&mut self, songs: &[(&str, &str)]) {
        for (title, artist) in songs {
            self.app.songs.advance(Duration::from_secs(60));
            self.app.songs.know(Song::new(*title, *artist));
            let count = self.app.services.songs.history().len();
            self.run(RECOGNIZE_QUIETLY);
            let songs = self.app.services.songs.clone();
            self.until("the song", |_| {
                songs.history().len() > count && !songs.is_running()
            });
        }
    }

    fn titles_are(&mut self, page: &Entity<SongsPage>, expected: &[&str]) {
        self.until("the titles", |cx| {
            page.read_with(cx, |page, _| page.titles()) == expected
        });
    }

    fn current(&self, page: &Entity<SongsPage>) -> String {
        page.read_with(self.cx, |page, _| {
            page.current().unwrap().song.title.clone()
        })
    }

    fn now(&self, page: &Entity<SongsPage>) -> Option<SongState> {
        page.read_with(self.cx, |page, cx| {
            Some(page.now()?.read(cx).state().clone())
        })
    }
}

fn songs_page(cx: &mut TestAppContext) -> Option<(Entity<SongsPage>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        let main = view.downcast::<MainWindow>().ok()?;
        let page = main.read_with(cx, |main, _| main.current_view())?;
        Some((page.downcast::<SongsPage>().ok()?, window))
    })
}

const HEARD: [(&str, &str); 3] = [("One", "Ann"), ("Two", "Bob"), ("Three", "Ann")];

#[gpui_kit::test]
fn the_page_asks_listens_and_shows_the_song_itself(cx: &mut TestAppContext) {
    let mut stage = Test::unasked(cx);
    let (page, window) = stage.page();
    assert!(
        stage
            .label(window, "empty-state")
            .unwrap()
            .starts_with("No songs yet"),
        "nothing there"
    );
    stage.click(window, "recognize-first");
    stage.until("the question", |cx| {
        page.read_with(cx, |page, _| page.now().is_some())
    });
    let text = stage.label(window, "song-question").unwrap();
    assert!(text.contains("IP address"), "{text}");
    for key in ["enter", "space"] {
        stage.press(window, key);
    }
    assert_eq!(stage.state(), SongState::Question);
    assert!(stage.app.songs.opened().is_empty());

    let gate = stage.app.songs.hold();
    stage.click(window, "song-allow");
    let songs = stage.app.songs.clone();
    stage.until("asking", |_| songs.asked() == 1);
    let status = stage.label(window, "song-status").unwrap();
    assert_eq!(status, "Asking Shazam\u{2026}");
    drop(gate);
    stage.titles_are(&page, &["Paper Boats (feat. Nobody)"]);
    assert!(matches!(stage.now(&page), Some(SongState::Found(_))));
    let found = stage.label(window, "song-found").unwrap();
    assert!(found.starts_with("Paper Boats"), "{found}");
    assert!(shown(stage.cx).is_none() && stage.told().is_empty());

    // The song that was opened stays, unlike in the window.
    stage.press(window, "enter");
    let opened = stage.app.opened.clone();
    stage.until("the browser", |_| opened.list().len() == 1);
    assert!(stage.now(&page).is_some());
    stage.press(window, mod_key!("."));
    let menus = Menus(window);
    assert!(menus.items(stage.cx).contains(&"Listen Again".to_owned()));
    menus.press(stage.cx, "escape");
    stage.press(window, "escape");
    assert_eq!((stage.now(&page), stage.state()), (None, SongState::Idle));
    // The keyboard is in the list again.
    stage.press(window, "enter");
    stage.until("the browser", |_| opened.list().len() == 2);

    // The command shows it here as well.
    stage.app.songs.advance(Duration::from_secs(60));
    stage.app.songs.answer([]);
    stage.run(RECOGNIZE);
    stage.until("the answer", |cx| {
        page.read_with(cx, |page, cx| {
            let now = page.now().map(|now| now.read(cx).state().clone());
            now == Some(SongState::NotFound)
        })
    });
    assert!(shown(stage.cx).is_none() && stage.told().is_empty());
    stage.click(window, "song-close");
    assert_eq!(stage.now(&page), None);
}

#[gpui_kit::test]
fn a_recognition_goes_on_without_the_page(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let (page, window) = stage.page();
    let gate = stage.app.songs.hold();
    stage.press(window, mod_key!("r"));
    let songs = stage.app.songs.clone();
    stage.until("asking", |_| songs.asked() == 1);
    assert!(stage.now(&page).is_some());
    drop(page);
    stage
        .app
        .services
        .request(Request::OpenPage("macros".into()));
    stage.until("the other page", |cx| songs_page(cx).is_none());
    drop(gate);
    // In the window, where the user is.
    let service = stage.app.services.songs.clone();
    stage.until("the end", |_| service.state() == SongState::Idle);
    stage.remembers(1);
    // The page has the song, and nothing on top of it.
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Paper Boats (feat. Nobody)"]);
    assert_eq!(stage.now(&page), None);

    // Another program is in front: the result is told, and stays on the page.
    let gate = stage.app.songs.hold();
    stage.app.songs.advance(Duration::from_secs(60));
    stage.press(window, mod_key!("r"));
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    stage.until("listening", |_| service.is_running());
    drop(gate);
    stage.is_told("No song found");
    assert_eq!(stage.now(&page), Some(SongState::NotFound));
    drop(page);
    // The page of a window that was closed does not speak for the next one.
    stage.app.services.request(Request::HideAll);
    stage.until("the window closing", |cx| songs_page(cx).is_none());
    let (page, window) = stage.page();
    assert_eq!(stage.now(&page), None);
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    // And the command opens the window there.
    stage.app.songs.advance(Duration::from_secs(60));
    stage.app.songs.know(fake::song());
    stage.run(RECOGNIZE);
    stage.found();
}

#[gpui_kit::test]
fn the_list_is_searched_and_used_with_the_keyboard(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.heard(&HEARD);
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Three", "Two", "One"]);
    let row = stage.act(window, |window, _| {
        window.find(("song", 1usize)).label().unwrap().to_owned()
    });
    assert!(
        row.starts_with("Two, Bob, ") && row.ends_with(", What I hear"),
        "{row}"
    );
    assert_eq!(stage.current(&page), "Three");
    stage.press(window, "down");
    stage.press(window, mod_key!("c"));
    assert_eq!(stage.clipboard().as_deref(), Some("Bob - Two"));
    stage.press(window, mod_key!("shift-c"));
    let two = "https://open.spotify.com/search/Bob%20Two";
    assert_eq!(stage.clipboard().as_deref(), Some(two));
    stage.press(window, "enter");
    let opened = stage.app.opened.clone();
    stage.until("the browser", |_| opened.list() == [two]);
    stage.press(window, "end");
    assert_eq!(stage.current(&page), "One");

    stage.press(window, mod_key!("f"));
    stage.act(window, |window, cx| {
        for key in ["a", "n", "n"] {
            window.press(key, cx);
        }
    });
    stage.titles_are(&page, &["Three", "One"]);
    // Copying in the field is not about the song.
    stage.press(window, "enter");
    stage.press(window, "down");
    assert_eq!(stage.current(&page), "One");
    stage.press(window, mod_key!("f"));
    stage.press(window, "z");
    stage.titles_are(&page, &[]);
    let nothing = stage.label(window, "songs-nothing").unwrap();
    assert_eq!(nothing, "Nothing matches \u{201c}annz\u{201d}.");
}

#[gpui_kit::test]
fn songs_are_removed_brought_back_and_cleared(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.heard(&HEARD);
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Three", "Two", "One"]);
    stage.press(window, "down");
    stage.press(window, "delete");
    stage.titles_are(&page, &["Three", "One"]);
    assert_eq!(stage.current(&page), "One", "the next one");
    assert_eq!(stage.history().entries().len(), 2);
    let mut bar = None;
    for _ in 0..200 {
        bar = stage.label(window, "undo-bar");
        if bar.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(bar.as_deref(), Some("Removed \u{201c}Two\u{201d}"));
    stage.press(window, mod_key!("z"));
    stage.titles_are(&page, &["Three", "Two", "One"]);
    assert_eq!(stage.current(&page), "Two");
    assert_eq!(stage.label(window, "undo-bar"), None);
    assert_eq!(stage.history().entries().len(), 3);

    Menus(window).take(stage.cx, ("song", 0usize), "Remove");
    stage.titles_are(&page, &["Two", "One"]);
    stage.click(window, "clear-songs");
    stage.press(window, "escape");
    assert_eq!(stage.history().entries().len(), 2, "only asked");
    stage.click(window, "clear-songs");
    stage.act(window, |window, cx| {
        let all = gpui_kit::base::test_support::snapshots(window);
        let button = all.iter().find(|it| it.label() == Some("Clear history"));
        let at = button.unwrap().bounds().center();
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    stage.titles_are(&page, &[]);
    assert!(stage.history().entries().is_empty());
    let paths = deck_core::paths::Paths::with_root(stage.folder.path());
    assert!(!paths.data_dir.join("songs/history.json").exists());
    stage.press(window, mod_key!("z"));
    stage.cx.run_until_parked();
    assert!(stage.app.services.songs.history().is_empty(), "for good");
}

#[gpui_kit::test]
fn the_menu_of_an_entry_is_the_same_everywhere(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.set(|songs| {
        for id in ["youtube", "youtube-music", "apple-music", "deezer"] {
            songs.switch(id, false);
        }
    });
    stage.heard(&HEARD);
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Three", "Two", "One"]);
    let expected = [
        "Open in Spotify",
        "Open in SoundCloud",
        "Copy Artist and Title",
        "Copy Link",
        "Music Providers\u{2026}",
        "Remove",
    ];
    let menus = Menus(window);
    menus.check(stage.cx, ("song", 1usize), &expected);
    assert_eq!(stage.current(&page), "Two");
    menus.check_keys(stage.cx, &expected);
    menus.press(stage.cx, mod_key!("."));
    assert_eq!(menus.items(stage.cx), expected);
    menus.press(stage.cx, "escape");
    stage.act(window, |window, cx| window.click(("more-song", 2usize), cx));
    assert_eq!(menus.items(stage.cx), expected);
    menus.choose(stage.cx, "Open in SoundCloud");
    let opened = stage.app.opened.clone();
    stage.until("the browser", |_| {
        opened.list() == ["https://soundcloud.com/search?q=Ann%20One"]
    });
    stage.act(window, |window, cx| window.click(("open-song", 0usize), cx));
    stage.until("the browser", |_| {
        opened.list().last().map(String::as_str)
            == Some("https://open.spotify.com/search/Ann%20Three")
    });
}

#[gpui_kit::test]
fn the_page_listens_to_what_it_says(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let (page, window) = stage.page();
    let listen = |stage: &mut Test| {
        stage.app.songs.advance(Duration::from_secs(60));
        stage.app.songs.know(fake::song());
        let songs = stage.app.songs.clone();
        let count = songs.opened().len();
        stage.press(window, mod_key!("r"));
        let service = stage.app.services.songs.clone();
        stage.until("the song", |_| {
            songs.opened().len() > count && !service.is_running()
        });
    };
    let source = stage.app.services.audio.listen_sources().remove(0);
    stage.set(|songs| songs.source = source.id.as_str().to_owned());
    stage.cx.run_until_parked();
    listen(&mut stage);
    assert_eq!(stage.app.songs.opened(), [source.id.as_str()]);
    // Chosen here, it is only for this page.
    stage.click(window, "song-source");
    stage.act(window, |window, cx| {
        for key in ["w", "h", "a", "t"] {
            window.press(key, cx);
        }
    });
    stage.press(window, "enter");
    let label = stage.label(window, "song-source").unwrap();
    assert_eq!(label, "Listen to: What I hear");
    // Another setting changes nothing about it.
    stage.set(|songs| songs.history_limit = 100);
    stage.cx.run_until_parked();
    listen(&mut stage);
    assert_eq!(stage.app.songs.opened(), [source.id.as_str(), ""]);
    assert_eq!(stage.settings().source, source.id.as_str());
    assert!(stage.now(&page).is_some());
}

#[gpui_kit::test]
fn covers_go_with_their_songs(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let red = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 0, 0]));
    let mut file = std::io::Cursor::new(Vec::new());
    red.write_to(&mut file, image::ImageFormat::Jpeg).unwrap();
    stage.app.songs.put_picture(file.into_inner());
    let (page, window) = stage.page();
    let paths = deck_core::paths::Paths::with_root(stage.folder.path());
    let folder = paths.data_dir.join("songs/covers");
    let count = || std::fs::read_dir(&folder).map_or(0, Iterator::count);
    stage.press(window, mod_key!("r"));
    stage.titles_are(&page, &["Paper Boats (feat. Nobody)"]);
    for _ in 0..200 {
        stage.act(window, |_, _| {});
        if count() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(count(), 1);
    // One request for the large one above and the small one in the list.
    assert_eq!(stage.app.songs.fetched(), [PICTURE]);
    stage.press(window, "escape");
    stage.press(window, "delete");
    stage.titles_are(&page, &[]);
    stage.until("the file going", |_| count() == 0);
}

#[gpui_kit::test]
fn without_a_history_the_page_says_so(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.set(|songs| songs.keep_history = false);
    stage.heard(&HEARD[..1]);
    stage.app.songs.advance(Duration::from_secs(60));
    stage.app.songs.know(Song::new("Two", "Bob"));
    stage.run(RECOGNIZE_QUIETLY);
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Two"]);
    assert!(stage.history().entries().is_empty());
    let about = stage.label(window, "page-about").unwrap();
    assert!(
        about.starts_with("The history is off in the settings"),
        "{about}"
    );
    stage.set(|songs| songs.keep_history = true);
    stage.cx.run_until_parked();
    assert_eq!(stage.label(window, "page-about"), None);
}

fn red_picture() -> Vec<u8> {
    let red = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 0, 0]));
    let mut file = std::io::Cursor::new(Vec::new());
    red.write_to(&mut file, image::ImageFormat::Jpeg).unwrap();
    file.into_inner()
}

impl Test<'_> {
    /// Puts songs with a cover each into the history. No cover is asked for yet.
    fn heard_with_covers(&mut self, count: usize) {
        for number in 0..count {
            let mut song = Song::new(format!("Song {number}"), "Ann");
            song.pictures.cover = Some(format!("https://images.example.com/{number}.jpg"));
            self.app.songs.advance(Duration::from_secs(60));
            self.app.songs.know(song);
            self.run(RECOGNIZE_QUIETLY);
            self.remembers(number + 1);
            let songs = self.app.services.songs.clone();
            self.until("the end", |_| songs.state() == SongState::Idle);
        }
        assert!(self.app.songs.fetched().is_empty());
    }

    /// Draws the window until this is so.
    fn drawn_until(&mut self, window: AnyWindowHandle, mut done: impl FnMut() -> bool) {
        for _ in 0..500 {
            self.act(window, |_, _| {});
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it did not happen");
    }

    fn cover_files(&self) -> usize {
        let paths = deck_core::paths::Paths::with_root(self.folder.path());
        std::fs::read_dir(paths.data_dir.join("songs/covers")).map_or(0, Iterator::count)
    }
}

#[gpui_kit::test]
fn covers_that_wait_are_not_asked_for_after_the_yes_is_taken_back(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.put_picture(red_picture());
    stage.heard_with_covers(4);
    let songs = stage.app.songs.clone();
    let gate = songs.hold_pictures();
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Song 3", "Song 2", "Song 1", "Song 0"]);
    stage.drawn_until(window, || songs.fetched().len() == 1);
    stage.set(|songs| songs.answer(QUESTION_VERSION, false));
    drop(gate);
    std::thread::sleep(Duration::from_millis(300));
    stage.act(window, |_, _| {});
    assert_eq!(songs.fetched().len(), 1);
    // They come after another yes.
    stage.set(|songs| songs.answer(QUESTION_VERSION, true));
    stage.drawn_until(window, || songs.fetched().len() >= 4);
}

#[gpui_kit::test]
fn a_smaller_history_has_fewer_covers(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.put_picture(red_picture());
    stage.heard_with_covers(3);
    let (_, window) = stage.page();
    let songs = stage.app.songs.clone();
    stage.drawn_until(window, || songs.fetched().len() == 3);
    for _ in 0..500 {
        if stage.cover_files() == 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(stage.cover_files(), 3);
    stage.set(|songs| songs.history_limit = 2);
    stage.remembers(2);
    assert_eq!(stage.cover_files(), 2);
    // One that comes on top pushes the oldest out.
    stage.app.songs.advance(Duration::from_secs(60));
    stage.app.songs.know(Song::new("New", "Bob"));
    stage.run(RECOGNIZE_QUIETLY);
    let service = stage.app.services.songs.clone();
    stage.until("the song", |_| service.history()[0].song.title == "New");
    assert_eq!(stage.cover_files(), 1);
}

#[gpui_kit::test]
fn listen_again_on_the_page_takes_the_source_it_names(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let (page, window) = stage.page();
    let gone = SoundError::Gone("firefox is not playing now".into());
    stage.app.songs.refuse(Some(gone));
    stage.run_with(RECOGNIZE, json!({"source": "mixer:app:firefox"}));
    let fails = |state: Option<SongState>| matches!(state, Some(SongState::Failed { .. }));
    stage.until("the error", |cx| {
        fails(page.read_with(cx, |page, cx| Some(page.now()?.read(cx).state().clone())))
    });
    stage.app.songs.refuse(None);
    stage.click(window, "song-source");
    stage.act(window, |window, cx| {
        for key in ["w", "h", "a", "t"] {
            window.press(key, cx);
        }
    });
    stage.press(window, "enter");
    assert!(fails(stage.now(&page)), "nothing starts by itself");
    assert_eq!(
        stage.label(window, "song-primary").as_deref(),
        Some("Listen Again")
    );
    stage.click(window, "song-primary");
    stage.remembers(1);
    assert_eq!(stage.app.songs.opened(), ["mixer:app:firefox", ""]);
    let label = stage.label(window, "song-source").unwrap();
    assert_eq!(label, "Listen to: What I hear");
}

#[gpui_kit::test]
fn the_page_takes_over_from_the_window(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let (page, main) = stage.page();
    VisualTestContext::from_window(main, stage.cx).deactivate_window();
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    assert_eq!(stage.now(&page), None, "only in one place");
    stage.lose(window);
    // The stage is the same as before, and nothing else has to happen first.
    assert_eq!(stage.now(&page), Some(SongState::Running(Stage::Asking)));
    stage.act(main, |window, _| window.activate_window());
    stage.click(main, "song-cancel");
    assert_eq!((stage.now(&page), stage.state()), (None, SongState::Idle));
    drop(gate);
}

#[gpui_kit::test]
fn escape_ends_the_listening_from_anywhere_on_the_page(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.heard(&HEARD);
    let (page, window) = stage.page();
    stage.titles_are(&page, &["Three", "Two", "One"]);
    for place in ["list", "search"] {
        stage.app.songs.advance(Duration::from_secs(60));
        stage.app.songs.know(fake::song());
        let gate = stage.app.songs.hold();
        stage.press(window, mod_key!("r"));
        let songs = stage.app.songs.clone();
        stage.until("asking", |_| songs.asked() == 1);
        match place {
            "list" => stage.act(window, |window, cx| window.click(("song", 1usize), cx)),
            _ => stage.press(window, mod_key!("f")),
        }
        assert!(stage.now(&page).is_some());
        stage.press(window, "escape");
        assert_eq!(
            (stage.now(&page), stage.state()),
            (None, SongState::Idle),
            "{place}"
        );
        drop(gate);
    }
    assert_eq!(stage.app.services.songs.history().len(), 3);
}

// Moving the window. It is drawn in a layer as large as the screen, as on Wayland.

/// Where the user has put the window, by screen, as it is written to the file.
fn kept(stage: &Test) -> deck_core::toml::Table {
    stage.app.services.settings.save().unwrap();
    let paths = deck_core::paths::Paths::with_root(stage.folder.path());
    let file = std::fs::read_to_string(paths.settings_file()).unwrap();
    let file: deck_core::toml::Table = file.parse().unwrap();
    let screens = file.get("song_window").and_then(|it| it.get("screens"));
    let screens = screens.and_then(|screens| screens.as_table().cloned());
    screens.unwrap_or_default()
}

impl Test<'_> {
    /// The window while it listens, over the whole screen.
    fn bar_on_layer(&mut self) -> AnyWindowHandle {
        self.cx.update(|cx| cx.set_global(PretendLayers));
        self.run(RECOGNIZE);
        self.window_with("the bar", |state| matches!(state, SongState::Running(_)))
    }

    /// Where the bar or the card is.
    fn place(&mut self, window: AnyWindowHandle) -> Bounds<Pixels> {
        self.bounds(window, "songs")
    }

    /// Drags what is there by this much.
    fn drag(&mut self, window: AnyWindowHandle, id: &'static str, by: (f32, f32)) {
        let from = self.bounds(window, id).center();
        let to = from + point(px(by.0), px(by.1));
        self.act(window, |window, cx| window.drag(from, to, cx));
    }

    fn screen(&mut self, window: AnyWindowHandle) -> Bounds<Pixels> {
        let size = self.act(window, |window, _| window.viewport_size());
        Bounds::new(Point::default(), size)
    }

    /// Lets Shazam answer.
    fn answered(&mut self, window: AnyWindowHandle) {
        self.app.songs.take_time(false);
        let view = shown(self.cx).unwrap().0;
        self.until("the answer", |cx| {
            view.read_with(cx, |view, _| !matches!(view.state(), SongState::Running(_)))
        });
        self.pass(ANIMATION);
        self.act(window, |_, _| {});
    }
}

#[gpui_kit::test]
fn the_window_is_dragged_and_the_card_grows_where_the_bar_is(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.take_time(true);
    let window = stage.bar_on_layer();
    let screen = stage.screen(window);
    let first = stage.place(window);
    assert_eq!(first.size, size(px(BAR.0), px(BAR.1)));
    assert_eq!(first.center(), screen.center());

    // By a text and by the bars that show how loud it is.
    stage.drag(window, "song-status", (-150.0, 90.0));
    let moved = stage.place(window);
    assert_eq!(moved.origin, first.origin + point(px(-150.0), px(90.0)));
    stage.drag(window, "song-levels", (50.0, 10.0));
    let bar = stage.place(window);
    assert_eq!(bar.origin, first.origin + point(px(-100.0), px(100.0)));

    // Not by a button, which still works.
    stage.drag(window, "song-source", (80.0, 80.0));
    stage.drag(window, "song-close", (80.0, 80.0));
    assert_eq!(stage.place(window), bar);
    assert!(matches!(stage.state(), SongState::Running(_)));

    stage.answered(window);
    let card = stage.place(window);
    assert_eq!(card.size, size(px(CARD.0), px(CARD.1)));
    assert_eq!(card.center(), bar.center());

    // The card as well, by its header and by its cover, and it is a bar there again.
    stage.drag(window, "song-heading", (60.0, -40.0));
    stage.drag(window, "song-found", (10.0, 0.0));
    let card = stage.place(window);
    assert_eq!(card.center(), bar.center() + point(px(70.0), px(-40.0)));
    for id in ["song-open-spotify", "song-actions", "song-primary"] {
        stage.drag(window, id, (0.0, 200.0));
        assert_eq!(stage.place(window), card, "{id}");
    }
    stage.app.songs.take_time(true);
    stage.app.songs.advance(Duration::from_secs(60));
    stage.press(window, mod_key!("r"));
    stage.pass(ANIMATION);
    let bar = stage.place(window);
    assert_eq!(bar.size, size(px(BAR.0), px(BAR.1)));
    assert_eq!(bar.center(), card.center());
}

#[gpui_kit::test]
fn at_an_edge_the_window_stays_on_the_screen(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.take_time(true);
    let window = stage.bar_on_layer();
    let screen = stage.screen(window);
    stage.drag(window, "song-status", (4000.0, 4000.0));
    let bar = stage.place(window);
    assert_eq!(bar.bottom_right(), screen.bottom_right());
    stage
        .app
        .songs
        .answer([Ok(Answer::NoMatch { listen_more: None })]);
    stage.answered(window);
    assert_eq!(stage.state(), SongState::NotFound);
    let card = stage.place(window);
    assert_eq!(card.bottom_right(), bar.bottom_right(), "it grows upwards");
    // By the words that say why there is no song.
    stage.drag(window, "song-nothing", (-4000.0, -4000.0));
    assert_eq!(stage.place(window).origin, screen.origin);
    // The screen becomes smaller.
    stage.drag(window, "song-nothing", (4000.0, 4000.0));
    let small = size(px(700.0), px(500.0));
    stage.cx.simulate_window_resize(window, small);
    let card = stage.place(window);
    assert_eq!(card.bottom_right(), point(small.width, small.height));
}

#[gpui_kit::test]
fn the_window_opens_where_it_was_and_is_put_back(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.app.songs.take_time(true);
    let window = stage.bar_on_layer();
    let first = stage.place(window);
    assert!(kept(&stage).is_empty());
    stage.drag(window, "song-status", (120.0, -80.0));
    let moved = stage.place(window);
    assert_eq!(kept(&stage).len(), 1);
    stage.press(window, "escape");
    stage.gone();
    let window = stage.bar_on_layer();
    assert_eq!(stage.place(window), moved);

    // Two clicks on the bar. One is not enough.
    stage.click(window, "song-status");
    assert_eq!(stage.place(window), moved);
    stage.act(window, |window, cx| window.double_click("song-status", cx));
    assert_eq!(stage.place(window), first);
    assert!(kept(&stage).is_empty());

    // The keys, which also stop at the edge and come back from there at once.
    stage.press(window, "alt-left");
    stage.press(window, "alt-up");
    let step = point(px(-24.0), px(-24.0));
    assert_eq!(stage.place(window).origin, first.origin + step);
    for _ in 0..80 {
        stage.press(window, "alt-left");
    }
    assert_eq!(stage.place(window).left(), px(0.0));
    stage.press(window, "alt-right");
    assert_eq!(stage.place(window).left(), px(24.0));

    // The menu, with the bar and with the song.
    let menus = Menus(window);
    menus.right_click(stage.cx, "song-status");
    assert_eq!(menus.items(stage.cx), ["Reset Position"]);
    menus.choose(stage.cx, "Reset Position");
    assert_eq!(stage.place(window), first);
    stage.press(window, "alt-down");
    stage.answered(window);
    assert_ne!(stage.place(window).center(), first.center());
    menus.right_click(stage.cx, "song-found");
    let items = menus.items(stage.cx);
    assert_eq!(items.last().map(String::as_str), Some("Reset Position"));
    menus.choose(stage.cx, "Reset Position");
    assert_eq!(stage.place(window).center(), first.center());
}

/// Opens the window in a run after one that left this for a screen.
fn after_a_restart(screen: &str, cx: &mut TestAppContext) -> (Point<Pixels>, Bounds<Pixels>) {
    let folder = tempfile::tempdir().unwrap();
    let paths = deck_core::paths::Paths::with_root(folder.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    let file = format!("[song_window.screens.\"{screen}\"]\nx = 0.25\ny = 0.75\n");
    std::fs::write(paths.settings_file(), file).unwrap();
    let mut stage = Test::start_in(folder, cx);
    stage.set(|songs| songs.answer(QUESTION_VERSION, true));
    stage.app.songs.take_time(true);
    let window = stage.bar_on_layer();
    assert_eq!(kept(&stage).len(), 1, "it is not forgotten");
    (stage.place(window).center(), stage.screen(window))
}

#[gpui_kit::test]
fn the_place_is_there_after_a_restart(cx: &mut TestAppContext) {
    let screen = cx.update(|cx| cx.primary_display().unwrap().uuid().unwrap());
    let (at, screen) = after_a_restart(&screen.to_string(), cx);
    let expected = point(screen.size.width * 0.25, screen.size.height * 0.75);
    let off = at - expected;
    assert!(off.x.abs() <= px(1.0) && off.y.abs() <= px(1.0), "{off:?}");
}

#[gpui_kit::test]
fn a_screen_that_is_gone_says_nothing_about_another(cx: &mut TestAppContext) {
    let (at, screen) = after_a_restart("a screen that is gone", cx);
    assert_eq!(at, screen.center());
}
