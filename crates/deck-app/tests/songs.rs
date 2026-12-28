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
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, VisualTestContext, Window, px,
    size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{
    Backends, Condition, OnConflict, RECOGNIZE, RECOGNIZE_QUIETLY, Request, STOP_LISTENING,
    ServiceId, SongState,
};
use rizzy_deck::songs::SongView;
use serde_json::json;
use std::time::Duration;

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
        let folder = tempfile::tempdir().unwrap();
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
        self.window_with("the song", |state| matches!(state, SongState::Found(_)))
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
        let result = self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        });
        // It may have closed.
        let _ = (self.cx).update_window(window, |_, window, cx| window.render_frame(cx));
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn press(&mut self, window: AnyWindowHandle, key: &str) {
        self.act(window, |window, cx| window.press(key, cx));
    }

    fn click(&mut self, window: AnyWindowHandle, id: &'static str) {
        self.act(window, |window, cx| window.click(id, cx));
    }

    /// What an element says.
    fn label(&mut self, window: AnyWindowHandle, id: &'static str) -> Option<String> {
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
    for how in ["escape", "focus"] {
        stage.run(RECOGNIZE_QUIETLY);
        let window = stage.window_with("the question", |state| *state == SongState::Question);
        match how {
            "escape" => stage.press(window, "escape"),
            _ => VisualTestContext::from_window(window, stage.cx).deactivate_window(),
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
            "button" => stage.click(window, "song-cancel"),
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
fn a_result_that_nobody_looks_at_is_a_notification(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.run(RECOGNIZE);
    let asks = |state: &SongState| *state == SongState::Running(Stage::Asking);
    let window = stage.window_with("asking", asks);
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    stage.gone();
    assert_eq!(
        stage.state(),
        SongState::Running(Stage::Asking),
        "it goes on"
    );
    // Again: the window is back, and nothing begins anew.
    stage.run(RECOGNIZE);
    let window = stage.window_with("asking", asks);
    VisualTestContext::from_window(window, stage.cx).deactivate_window();
    stage.gone();
    assert_eq!(stage.app.songs.opened().len(), 1);
    drop(gate);
    let body = stage.is_told("Paper Boats (feat. Nobody)");
    assert_eq!(
        body,
        "The Example & Nobody\nPaper Boats - Single \u{b7} 2026"
    );
    assert_eq!(stage.history().entries().len(), 1);
    assert_eq!(stage.state(), SongState::Idle, "it was told");
    assert!(shown(stage.cx).is_none());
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
