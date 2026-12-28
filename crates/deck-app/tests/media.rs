//! The page Media beside the recorder: what it shows of a recording that runs, and what becomes of its end. The
//! list and the player themselves are in the tests of the player.

#[path = "support/player.rs"]
mod support;

use deck_recorder::{
    Phase, RecorderSettings, RecorderState, Scene, SceneCollection, SceneItem, SourceSpec,
};
use gpui_kit::{TestAppContext, px, size};
use rizzy_deck::mod_key;
use rizzy_deck::pages::recorder::RecorderPage;
use rizzy_deck::services::headless::settle;
use rizzy_deck::services::{Diagnostic, ServiceId};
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
