//! The page Media beside the recorder: what it shows of a recording that runs, and what becomes of its end. The
//! list and the player themselves are in the tests of the player.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/player.rs"]
mod support;

use deck_media::Kind;
use deck_recorder::{
    Phase, RecorderSettings, RecorderState, Scene, SceneCollection, SceneItem, SourceSpec,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, px, size};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::media::View;
use rizzy_deck::pages::recorder::RecorderPage;
use rizzy_deck::services::headless::settle;
use rizzy_deck::services::{Diagnostic, REMEMBER_FILES, Request, ServiceId};
use std::path::PathBuf;
use std::time::Duration;
use support::{Test, split};

const CONTROLS: [&str; 3] = ["mark", "pause", "record"];

fn running() -> RecorderState {
    RecorderState {
        phase: Phase::Recording,
        elapsed: Duration::from_secs(65),
        ..RecorderState::default()
    }
}

#[gpui_kit::test]
fn a_running_recording_is_controlled_here_and_none_is_offered(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    for id in CONTROLS {
        assert!(!test.has(cx, id), "{id} without a recording");
    }
    assert!(!test.has(cx, "recorder-status"));
    let column = test.bounds(cx, "left-column");
    test.page.update(cx, |page, cx| page.pretend(running(), cx));
    for id in CONTROLS {
        assert!(test.has(cx, id), "{id}");
    }
    assert_eq!(test.label(cx, "record"), "Stop recording");
    assert_eq!(test.label(cx, "pause"), "Pause");
    assert!(test.label(cx, "recorder-status").starts_with("1:05"));
    assert_eq!(test.bounds(cx, "left-column"), column, "the list stays");
    // Nothing leaves the smallest window.
    cx.simulate_window_resize(test.window, size(px(410.0), px(520.0)));
    for id in CONTROLS.into_iter().chain(["recorder-status"]) {
        let bounds = test.bounds(cx, id);
        assert!(bounds.right() <= px(410.0), "{id}: {bounds:?}");
    }
    let state = RecorderState::default();
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    assert!(!test.has(cx, "record"));
}

/// Recording is not the only thing that goes on while somebody looks at the recordings.
#[gpui_kit::test]
fn the_replay_is_saved_here_and_what_is_finished_is_told(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    assert!(!test.has(cx, "save-replay"));
    let column = test.bounds(cx, "left-column");
    let mut state = RecorderState::default();
    state.replay.active = true;
    state.replay.buffered = Duration::from_secs(30);
    let replay = state.clone();
    test.page.update(cx, |page, cx| page.pretend(replay, cx));
    assert_eq!(test.label(cx, "save-replay"), "Save replay");
    assert_eq!(test.label(cx, "recorder-status"), "Replay 0:30");
    for id in CONTROLS {
        assert!(!test.has(cx, id), "{id} without a recording");
    }
    state.finishing_folders.push(test.path("one"));
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    let status = "Finishing files\u{2026}, Replay 0:30";
    assert_eq!(test.label(cx, "recorder-status"), status);
    assert_eq!(test.bounds(cx, "left-column"), column, "the list stays");
    // With everything at once, nothing leaves the smallest window.
    let mut all = running();
    all.replay.active = true;
    test.page.update(cx, |page, cx| page.pretend(all, cx));
    cx.simulate_window_resize(test.window, size(px(410.0), px(520.0)));
    for id in CONTROLS
        .into_iter()
        .chain(["save-replay", "recorder-status"])
    {
        let bounds = test.bounds(cx, id);
        assert!(bounds.right() <= px(410.0), "{id}: {bounds:?}");
    }
}

/// A recording that failed is missed here first.
#[gpui_kit::test]
fn problems_of_the_recorder_are_told_here(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    let diagnostics = &test.app.services.diagnostics;
    let problem = |service, key| Diagnostic::warning(service, key, "It did not work.");
    diagnostics.report(problem(ServiceId::Recorder, "disk"));
    settle(cx, "the note", |cx| test.has(cx, "problem-disk"));
    diagnostics.report(problem(ServiceId::Capture, "screens"));
    settle(cx, "the other note", |cx| test.has(cx, "problem-screens"));
    diagnostics.report(problem(ServiceId::Audio, "other"));
    diagnostics.clear(ServiceId::Recorder, "disk");
    settle(cx, "its end", |cx| !test.has(cx, "problem-disk"));
    assert!(!test.has(cx, "problem-other"));
}

#[gpui_kit::test]
fn what_is_still_written_is_not_deleted(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    let question = "Delete recording";
    test.click_first_row(cx);
    // It runs, and then its end is saved.
    let mut finishing = RecorderState::default();
    finishing.finishing_folders.push(test.path("one"));
    let running = RecorderState {
        folder: Some(test.path("one")),
        ..running()
    };
    for state in [running, finishing] {
        test.page.update(cx, |page, cx| page.pretend(state, cx));
        test.click_first_row(cx);
        test.press(cx, &["delete"]);
        assert!(!test.has_label(cx, question));
    }
    // The other one can be deleted all the while.
    let second = test.row(cx, 1);
    test.right_click(cx, second);
    test.click_label(cx, "Delete recording\u{2026}");
    assert!(test.has_label(cx, question));
    test.press(cx, &["escape"]);
    let state = RecorderState::default();
    test.page.update(cx, |page, cx| page.pretend(state, cx));
    test.click_first_row(cx);
    test.press(cx, &["delete"]);
    assert!(test.has_label(cx, question));
}

#[gpui_kit::test]
fn both_pages_say_that_ffmpeg_is_missing(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    let diagnostics = &test.app.services.diagnostics;
    diagnostics.clear(ServiceId::Recorder, "ffmpeg");
    cx.run_until_parked();
    let id = "problem-ffmpeg";
    assert!(!test.has(cx, id));
    let problem = "Recording needs ffmpeg, which was not found.";
    diagnostics.report(Diagnostic::warning(ServiceId::Recorder, "ffmpeg", problem));
    settle(cx, "the note", |cx| test.has(cx, id));
    assert!(test.has(cx, "check-ffmpeg") && test.has(cx, "choose-ffmpeg"));
    test.leave(cx);
    assert!(test.has(cx, id) && test.has(cx, "check-ffmpeg"));
    diagnostics.clear(ServiceId::Recorder, "ffmpeg");
    settle(cx, "the page Recorder without it", |cx| !test.has(cx, id));
    test.come_back(cx);
    assert!(!test.has(cx, id));
}

#[gpui_kit::test]
fn an_empty_list_leads_to_the_recorder(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[]);
    test.click(cx, "open-recorder");
    settle(cx, "the page Recorder", |cx| test.has(cx, "stage"));
    test.come_back(cx);
    assert!(test.has(cx, "open-recorder"));
}

/// As the button on the page Recorder does. Whoever leaves the page takes the rest of the questions back.
#[gpui_kit::test]
fn the_key_that_records_asks_for_what_nobody_has_chosen(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[]);
    assert_eq!(test.app.screens.asks(), 0);
    // The scene that is there at first has a screen that nobody has chosen.
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "the question", |_| test.app.screens.asks() == 1);
    let recorder = test.app.services.recorder.handle().unwrap();
    recorder.stop();
    test.leave(cx);
    test.come_back(cx);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(test.app.screens.asks(), 1, "only the key asks");
}

#[gpui_kit::test]
#[ignore = "needs ffmpeg"]
fn a_recording_is_controlled_with_the_keys_and_listed_when_it_ends(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    let recorder = test.app.services.recorder.handle().unwrap();
    let color = SourceSpec::Color {
        color: deck_core::color::Rgb::new(200, 40, 40),
    };
    let item = SceneItem::new(color, 0.0, 0.0, 400.0, 200.0);
    let scene = Scene::new("Test").with_item(item);
    recorder.set_scenes(SceneCollection::of(scene)).unwrap();
    let settings = &test.app.services.settings;
    settings
        .update(|settings: &mut RecorderSettings| {
            settings.quality = deck_recorder::Quality::Small;
        })
        .unwrap();
    let count = |cx: &TestAppContext| {
        let titles = test.page.read_with(cx, |page, _| page.recording_titles());
        titles.map_or(0, |titles| titles.len())
    };
    // The keys work with a row that has the keyboard, too.
    test.click_first_row(cx);
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "the recording", |_| {
        recorder.state().elapsed > Duration::from_millis(1200)
    });
    test.press(cx, &[mod_key!("b")]);
    settle(cx, "the mark", |_| recorder.state().marks == 1);
    test.press(cx, &[mod_key!("p")]);
    settle(cx, "the pause", |cx| {
        test.label(cx, "recorder-status").starts_with("Paused at")
    });
    test.click(cx, "pause");
    settle(cx, "going on", |_| {
        recorder.state().phase == Phase::Recording
    });
    let folder = recorder.state().folder.unwrap();
    assert_eq!(count(cx), 1);
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "the new recording in the list", |cx| count(cx) == 2);
    settle(cx, "the end", |_| recorder.state().finishing == 0);
    assert!(folder.exists() && !test.has(cx, "record"));

    // One that ends while another page is open is there afterwards.
    test.app.open_page::<RecorderPage>(cx);
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "another recording", |_| {
        recorder.state().elapsed > Duration::from_millis(1200)
    });
    test.press(cx, &[mod_key!("r")]);
    settle(cx, "its end", |_| {
        !recorder.is_recording() && recorder.state().finishing == 0
    });
    test.come_back(cx);
    settle(cx, "it in the list", |cx| count(cx) == 3);
}

const ACTIONS: [&str; 4] = ["Open", "Show in Folder", "Copy Path", "Remove from Recent"];

/// The names in the list of recent files.
fn recent(test: &Test, cx: &TestAppContext) -> Vec<String> {
    let paths = test
        .page
        .read_with(cx, |page, cx| page.files().read(cx).paths());
    let name = |path: PathBuf| path.file_name().unwrap().to_string_lossy().into_owned();
    paths.into_iter().map(name).collect()
}

/// Goes to the other view as a person does.
fn show(test: &Test, cx: &mut TestAppContext, view: &str) {
    test.click_label(cx, view);
    cx.run_until_parked();
}

/// Pictures with these names, of which the first one was opened last.
fn opened(test: &Test, names: &[&str]) -> Vec<PathBuf> {
    let files = names.iter().map(|name| test.folder.path().join(name));
    let files: Vec<PathBuf> = files.collect();
    for file in files.iter().rev() {
        std::fs::write(file, "").unwrap();
        (test.app.services.recent).add(file.clone(), Kind::Picture);
    }
    files
}

#[gpui_kit::test]
fn recent_files_are_a_view_of_the_page(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.player(cx)
        .update(cx, |player, cx| player.toggle_play(cx));
    assert!(test.ask(cx, |player| player.is_playing()));
    show(&test, cx, "Recent files");
    assert!(
        !test.ask(cx, |player| player.is_playing()),
        "nobody sees it"
    );
    assert!(!test.has(cx, "left-column"));
    let state = test.label(cx, "empty-state");
    assert!(state.starts_with("No recent files."), "{state}");
    // The files of the test are never read here.
    let files = opened(&test, &["a.png", "b.png", "c.png"]);
    settle(cx, "the list", |cx| {
        recent(&test, cx) == ["a.png", "b.png", "c.png"]
    });
    assert!(test.has_label(cx, "Recent files"));

    // The keys of the list, and nothing past its ends.
    test.act(cx, |window, cx| window.click(("recent-file", 0_usize), cx));
    test.press(cx, &["down", "down", "down", "up"]);
    test.press(cx, &["delete"]);
    settle(cx, "one less", |cx| recent(&test, cx) == ["a.png", "c.png"]);
    assert!(files[1].exists(), "only the list forgets it");
    // The one in its place has the keyboard now.
    test.press(cx, &["delete"]);
    settle(cx, "one left", |cx| recent(&test, cx) == ["a.png"]);

    // The other view is as it was, and stays while another page is open.
    show(&test, cx, "Recordings");
    assert!(test.has(cx, "left-column"));
    show(&test, cx, "Recent files");
    test.leave(cx);
    test.come_back(cx);
    assert!(
        test.page
            .read_with(cx, |page, _| page.view() == View::Files)
    );
    test.app.services.request(Request::OpenAt {
        page: "media".into(),
        part: View::Recordings.part().into(),
    });
}

#[gpui_kit::test]
fn a_recent_file_has_one_set_of_actions(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[]);
    let files = opened(&test, &["a.png", "b.png"]);
    show(&test, cx, "Recent files");
    settle(cx, "the list", |cx| recent(&test, cx).len() == 2);
    let menus = Menus(test.window);
    for row in 0..2_usize {
        menus.check(cx, ("recent-file", row), &ACTIONS);
    }
    menus.check_keys(cx, &ACTIONS);
    menus.take(cx, ("recent-file", 1_usize), "Copy Path");
    let copied = cx.read_from_clipboard().and_then(|it| it.text());
    assert_eq!(copied, Some(files[1].display().to_string()));
    menus.take(cx, ("recent-file", 1_usize), "Show in Folder");
    settle(cx, "the folder", |_| {
        let opened = test.app.opened.list();
        opened.iter().any(|it| it.contains("b.png"))
    });

    // One that is gone is still listed, since its disk may only be away.
    std::fs::remove_file(&files[0]).unwrap();
    show(&test, cx, "Recordings");
    show(&test, cx, "Recent files");
    settle(cx, "the news", |cx| {
        let mut label = String::new();
        test.act(cx, |window, _| {
            let first = window.find_all("file").remove(0);
            label = first.label().unwrap_or_default().to_owned();
        });
        label.contains("Not there any more")
    });
    menus.check(
        cx,
        ("recent-file", 0_usize),
        &["Open", "Copy Path", "Remove from Recent"],
    );
    menus.take(cx, ("recent-file", 0_usize), "Remove from Recent");
    settle(cx, "one less", |cx| recent(&test, cx) == ["b.png"]);
}

#[gpui_kit::test]
fn who_does_not_want_a_list_has_none(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[]);
    opened(&test, &["a.png"]);
    show(&test, cx, "Recent files");
    settle(cx, "the list", |cx| recent(&test, cx).len() == 1);
    let settings = &test.app.services.settings;
    settings.set_value(REMEMBER_FILES, false).unwrap();
    settle(cx, "the end of the list", |cx| recent(&test, cx).is_empty());
    let state = test.label(cx, "empty-state");
    assert!(state.starts_with("Opened files are not listed."), "{state}");
    opened(&test, &["b.png"]);
    settings.set_value(REMEMBER_FILES, true).unwrap();
    settle(cx, "an empty list", |cx| {
        test.label(cx, "empty-state")
            .starts_with("No recent files.")
    });
    settings.set_value(REMEMBER_FILES, false).unwrap();
    settle(cx, "the button", |cx| test.has(cx, "open-viewer-setting"));
    test.click(cx, "open-viewer-setting");
    settle(cx, "the setting", |cx| {
        test.has(cx, "setting-viewer.remember_files")
    });
}

#[gpui_kit::test]
fn a_file_is_opened_from_here_in_the_smallest_window_too(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[]);
    test.press(cx, &[mod_key!("o")]);
    settle(cx, "the dialog", |cx| cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.simulate_window_resize(test.window, size(px(410.0), px(520.0)));
    test.click(cx, "open-file");
    settle(cx, "the dialog", |cx| cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    opened(
        &test,
        &["a file with a name that is much too long for such a window.png"],
    );
    show(&test, cx, "Recent files");
    settle(cx, "the list", |cx| recent(&test, cx).len() == 1);
    for id in ["open-file", "media-view", "file"] {
        let bounds = test.bounds(cx, id);
        assert!(bounds.right() <= px(410.0), "{id}: {bounds:?}");
    }
    // With everything that a recording adds.
    let mut all = running();
    all.replay.active = true;
    test.page.update(cx, |page, cx| page.pretend(all, cx));
    let bounds = test.bounds(cx, "open-file");
    assert!(bounds.right() <= px(410.0), "{bounds:?}");
}
