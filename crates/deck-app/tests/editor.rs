//! Trims made-up recordings, exports them, and goes on with versions of them: with keys, clicks and drags on a window
//! that is laid out but not shown. Folders and lists of versions are real; the videos are written by a stand-in.

#[path = "support/player.rs"]
mod support;

use deck_core::serde_json::{self, Value};
use deck_recorder::VideoCodec;
use deck_recorder::takes::fake::FakeFile;
use deck_recorder::takes::{EDITS_FILE, Edit, EditsFile, FilmFormat};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, point, px, size};
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::media::timeline::Timeline;
use rizzy_deck::services::PlaybackSettings;
use rizzy_deck::services::headless::settle;
use std::time::Duration;
use support::{Made, Test, names_in, split, write, write_version};

const SECOND: Duration = Duration::from_secs(1);

fn sounds() -> FakeFile {
    FakeFile {
        sounds: 1,
        ..FakeFile::video(1920, 1080)
    }
}

/// What the tests of the player have no use for.
trait Editing {
    fn edit(&self, cx: &mut TestAppContext);
    fn trim(&self, cx: &mut TestAppContext) -> (u64, Option<u64>);
    fn set(&self, cx: &mut TestAppContext, start: u64, end: u64);
    fn exactly(&self, cx: &mut TestAppContext, millis: u64);
    fn edits(&self, name: &str) -> EditsFile;
    fn state(&self, cx: &mut TestAppContext) -> String;
    fn versions(&self, cx: &mut TestAppContext) -> Vec<String>;
    fn timeline(&self, cx: &mut TestAppContext, share: f32) -> Point<Pixels>;
    fn drag_to(&self, cx: &mut TestAppContext, id: &str, to: Point<Pixels>, modifiers: Modifiers);
    fn words(&self, cx: &mut TestAppContext) -> Vec<String>;
    fn click_version(&self, cx: &mut TestAppContext, number: u32);
}

impl Editing for Test {
    /// Edits the recording that is open.
    fn edit(&self, cx: &mut TestAppContext) {
        self.wait(cx);
        self.give_keys(cx);
        self.press(cx, &["e"]);
        self.wait(cx);
        assert!(self.has(cx, "edit-bar") && self.has(cx, "timeline"));
    }

    fn trim(&self, cx: &mut TestAppContext) -> (u64, Option<u64>) {
        self.ask(cx, |player| (player.edit().start_ms, player.edit().end_ms))
    }

    /// Goes to these seconds and sets the ends there, with keys.
    fn set(&self, cx: &mut TestAppContext, start: u64, end: u64) {
        self.give_keys(cx);
        self.press(cx, &["x", "home"]);
        for _ in 0..start {
            self.press(cx, &["shift-right"]);
        }
        self.press(cx, &["i", "end"]);
        for _ in end..10 {
            self.press(cx, &["shift-left"]);
        }
        // The picture that is seen is kept, so this is the one before.
        self.press(cx, &[","]);
        self.exactly(cx, end * 1000 - 17);
        self.press(cx, &["o"]);
        assert_eq!(self.trim(cx), (start * 1000, Some(end * 1000)));
    }

    /// Until this very picture is there.
    fn exactly(&self, cx: &mut TestAppContext, millis: u64) {
        let wanted = Duration::from_millis(millis);
        settle(cx, &format!("{wanted:?}"), |cx| {
            self.position(cx).abs_diff(wanted) < Duration::from_millis(3)
        });
    }

    fn edits(&self, name: &str) -> EditsFile {
        let text = std::fs::read_to_string(self.path(name).join(EDITS_FILE)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn state(&self, cx: &mut TestAppContext) -> String {
        self.label(cx, "edit-state")
    }

    /// The rows of the versions from the top.
    fn versions(&self, cx: &mut TestAppContext) -> Vec<String> {
        let mut found = Vec::new();
        self.act(cx, |window, _| {
            for number in (1_u32..10).rev() {
                let row = window.try_find(("version", number));
                found.extend(row.and_then(|row| Some(row.label()?.to_owned())));
            }
        });
        found
    }

    /// A place on the timeline.
    fn timeline(&self, cx: &mut TestAppContext, share: f32) -> Point<Pixels> {
        let all = self.bounds(cx, "timeline");
        let inset = px(8.0);
        let width = all.size.width - inset * 2.0;
        point(all.left() + inset + width * share, all.center().y)
    }

    fn drag_to(&self, cx: &mut TestAppContext, id: &str, to: Point<Pixels>, modifiers: Modifiers) {
        let from = self.center(cx, id);
        self.act(cx, |window, cx| {
            window.change_modifiers(modifiers, cx);
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
        });
        // The first drawing after the press listens to the pointer.
        self.act(cx, |window, cx| {
            let half = point((from.x + to.x) / 2.0, from.y);
            window.pointer_move(half, Some(MouseButton::Left), cx);
            window.pointer_move(to, Some(MouseButton::Left), cx);
            window.pointer_up(to, MouseButton::Left, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
    }

    /// Everything that is written in the window.
    fn words(&self, cx: &mut TestAppContext) -> Vec<String> {
        let mut found = Vec::new();
        self.act(cx, |window, _| {
            let all = window.elements().into_iter();
            for element in all {
                let said = [element.label(), element.description()];
                found.extend(said.into_iter().flatten().map(ToOwned::to_owned));
            }
        });
        found
    }

    fn click_version(&self, cx: &mut TestAppContext, number: u32) {
        self.act(cx, |window, cx| window.click(("version", number), cx));
        self.wait(cx);
    }
}

fn open(cx: &mut TestAppContext) -> Test {
    Test::open(cx, &[("one", split()), ("two", split())])
}

/// One with small videos, which are put together quickly.
fn open_small(cx: &mut TestAppContext) -> Test {
    Test::open(cx, &[("one", small()), ("two", small())])
}

fn small<'a>() -> Made<'a> {
    Made {
        videos: &[
            ("Wide", (640, 360)),
            ("Left", (640, 360)),
            ("Right", (640, 360)),
        ],
        ..split()
    }
}

/// Such recordings, with versions of the first one that have only these seconds of it.
fn open_with(cx: &mut TestAppContext, versions: &[(u64, u64)]) -> Test {
    let folder = tempfile::tempdir().unwrap();
    for (name, created) in [("one", 1000), ("two", 999)] {
        write(
            &folder.path().join("recordings").join(name),
            created,
            &split(),
        );
    }
    for (start, end) in versions {
        write_version(&folder.path().join("recordings/one"), *start..*end);
    }
    let test = Test::open_folder(cx, folder, |backends| backends);
    test.wait(cx);
    assert_eq!(test.versions(cx).len(), versions.len());
    test
}

const KEPT: &str = "The recording stays as it is. Your changes are kept beside it";
const NOTHING_CHANGED: &str = "Nothing is changed";

fn is_editing(test: &Test, cx: &TestAppContext) -> bool {
    test.ask(cx, RecordingPlayer::is_editing)
}

#[gpui_kit::test]
fn the_ends_are_set_with_keys_and_undone(cx: &mut TestAppContext) {
    let test = open(cx);
    test.wait(cx);
    // Its own keys do nothing before.
    test.give_keys(cx);
    test.press(cx, &["i", "o", "x", "ctrl-s"]);
    assert!(!test.has(cx, "timeline") && test.trim(cx) == (0, None));

    test.edit(cx);
    assert!(test.has_label(cx, "Editing the original"));
    assert_eq!(test.state(cx), NOTHING_CHANGED);
    test.press(cx, &["shift-right", "."]);
    test.exactly(cx, 1017);
    test.press(cx, &["i"]);
    // To the millisecond in which that picture begins.
    assert_eq!(test.trim(cx), (1016, None));
    assert_eq!(test.state(cx), KEPT);
    assert_eq!(
        test.label(cx, "trim-times"),
        "Start 0:01.01  \u{b7}  End 0:10.00  \u{b7}  Length 0:08.98"
    );
    // The picture that is seen at the end is the last one that is kept.
    test.press(cx, &["end", "o"]);
    assert_eq!(test.trim(cx), (1016, None), "that is all there is");
    test.press(cx, &["shift-left", "o"]);
    assert_eq!(test.trim(cx), (1016, Some(9016)));
    test.exactly(cx, 9000);

    // The keys of the player stay within it.
    test.press(cx, &["end"]);
    test.exactly(cx, 9016);
    test.press(cx, &["home", "left"]);
    test.exactly(cx, 1017);
    // There are marks at two and six seconds.
    test.press(cx, &["n"]);
    test.exactly(cx, 2000);

    test.press(cx, &["ctrl-z"]);
    assert_eq!(test.trim(cx), (1016, None));
    test.press(cx, &["ctrl-z"]);
    assert_eq!(test.trim(cx), (0, None));
    test.press(cx, &["ctrl-z"]);
    assert_eq!(test.trim(cx), (0, None), "there is nothing more");
    test.press(cx, &["ctrl-shift-z", "ctrl-y"]);
    assert_eq!(test.trim(cx), (1016, Some(9016)));
    test.press(cx, &["x"]);
    assert_eq!(test.trim(cx), (0, None));
    test.click(cx, "undo");
    assert_eq!(test.trim(cx), (1016, Some(9016)));

    // It is kept beside the recording, and nothing else is.
    test.save(cx);
    let edits = test.edits("one");
    assert_eq!(
        (edits.draft.start_ms, edits.draft.end_ms),
        (1016, Some(9016))
    );
    assert!(edits.versions.is_empty() && !test.path("two").join(EDITS_FILE).exists());
}

#[gpui_kit::test]
fn an_edge_is_dragged_and_jumps_to_marks(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    // Near the mark at two seconds, but not on it.
    let near = test.timeline(cx, 0.2) + point(px(4.0), px(0.0));
    test.drag_to(cx, "trim-start", near, Modifiers::default());
    assert_eq!(test.trim(cx), (2000, None));
    test.at(cx, 2000);
    let (start, _) = {
        test.drag_to(cx, "trim-start", near, Modifiers::alt());
        test.trim(cx)
    };
    assert!((2001..2100).contains(&start), "{start}");
    // Every time is that of a picture.
    let pictures = Duration::from_millis(start).as_secs_f64() * 60.0;
    assert!((pictures - pictures.round()).abs() < 0.07, "{pictures}");

    let to = test.timeline(cx, 0.75);
    test.drag_to(cx, "trim-end", to, Modifiers::alt());
    let (_, end) = test.trim(cx);
    assert!(end.unwrap().abs_diff(7500) < 20, "{end:?}");
    // One cannot pass the other.
    let far = test.timeline(cx, 0.0);
    test.drag_to(cx, "trim-end", far, Modifiers::alt());
    assert_eq!(test.trim(cx).1, Some(start + 100));

    // Each drag is one step, however far it went.
    test.give_keys(cx);
    test.press(cx, &["ctrl-z"]);
    assert_eq!(test.trim(cx), (start, end));
    test.press(cx, &["ctrl-z", "ctrl-z"]);
    assert_eq!(test.trim(cx), (2000, None));
    test.press(cx, &["ctrl-z"]);
    assert_eq!(test.trim(cx), (0, None));
}

#[gpui_kit::test]
fn the_time_is_dragged_within_what_is_kept(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    test.set(cx, 2, 6);
    let from = test.timeline(cx, 0.3);
    test.act(cx, |window, cx| {
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_up(from, MouseButton::Left, cx);
    });
    test.at(cx, 3000);
    let outside = test.timeline(cx, 0.9);
    test.act(cx, |window, cx| {
        window.pointer_down(outside, MouseButton::Left, cx);
        window.pointer_up(outside, MouseButton::Left, cx);
    });
    test.at(cx, 6000);
    // The keys go on working after it, and it plays from the start to the end of what is kept.
    test.press(cx, &["space"]);
    settle(cx, "the end", |cx| {
        test.app.speaker.advance(Duration::from_millis(10));
        test.act(cx, |_, _| {});
        let at = test.position(cx);
        assert!(at >= 2 * SECOND && at <= 6 * SECOND, "{at:?}");
        !test.ask(cx, RecordingPlayer::is_playing)
    });
    test.at(cx, 6000);
}

#[gpui_kit::test]
fn an_edge_with_the_keyboard_moves_by_pictures(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    let take = |cx: &mut TestAppContext, id: &str| {
        let at = test.center(cx, id);
        test.act(cx, |window, cx| {
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    };
    take(cx, "trim-start");
    test.press(cx, &["shift-right", "right"]);
    assert_eq!(test.trim(cx), (1016, None));
    test.at(cx, 1017);
    test.press(cx, &["right", "left", "left"]);
    assert_eq!(test.trim(cx), (1000, None));
    test.press(cx, &["home"]);
    assert_eq!(test.trim(cx), (0, None));
    // Space plays, although the edge has the keyboard.
    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["space"]);
    take(cx, "trim-end");
    test.press(cx, &["left"]);
    assert_eq!(test.trim(cx), (0, Some(9983)));
    test.press(cx, &["shift-left"]);
    assert_eq!(test.trim(cx), (0, Some(8983)));
    test.press(cx, &["end"]);
    assert_eq!(test.trim(cx), (0, None));
    // They take turns, and Tab reaches both.
    test.press(cx, &["home"]);
    assert_eq!(test.trim(cx), (0, Some(100)), "the least that can be kept");
}

#[gpui_kit::test]
fn a_look_from_nearer_shows_less_time(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    let seen = |cx: &mut TestAppContext| {
        let player = test.player(cx);
        let timeline: Entity<Timeline> =
            player.read_with(cx, |player, _| player.timeline().unwrap());
        timeline.read_with(cx, |timeline, _| timeline.seen())
    };
    assert_eq!(seen(cx), Duration::ZERO..10 * SECOND);
    test.press(cx, &["right", "=", "="]);
    let near = seen(cx);
    assert!(
        near.end - near.start < 5 * SECOND && near.contains(&(5 * SECOND)),
        "{near:?}"
    );
    // The time stays in view.
    test.press(cx, &["home"]);
    test.at(cx, 0);
    assert_eq!(seen(cx).start, Duration::ZERO);
    let at = test.timeline(cx, 0.5);
    test.act(cx, |window, cx| {
        let away = gpui_kit::ScrollDelta::Pixels(point(px(0.0), px(-60.0)));
        window.pointer_move(at, None, cx);
        window.scroll("timeline", away, cx);
    });
    assert!(seen(cx).start > Duration::ZERO);
    test.click(cx, "zoom-out");
    test.click(cx, "zoom-out");
    assert_eq!(seen(cx), Duration::ZERO..10 * SECOND);
}

#[gpui_kit::test]
fn versions_from_before_are_played_and_edited(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6), (3, 6)]);
    let rows = test.versions(cx);
    assert!(rows[1].starts_with("v2, 0:04  \u{b7}  "), "{rows:?}");

    // The arrow keys go through them, the newest first, and then on to the next recording.
    test.click_version(cx, 3);
    assert_eq!(test.ask(cx, RecordingPlayer::duration), 3 * SECOND);
    test.press(cx, &["down"]);
    test.wait(cx);
    assert_eq!(test.ask(cx, RecordingPlayer::version), Some(2));
    assert_eq!(test.ask(cx, RecordingPlayer::duration), 4 * SECOND);
    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["space", "up", "up"]);
    test.wait(cx);
    assert_eq!(test.ask(cx, RecordingPlayer::version), None);
    assert_eq!(test.ask(cx, RecordingPlayer::duration), 10 * SECOND);
    test.press(cx, &["down", "down", "down"]);
    assert_eq!(test.shown(cx), "two");
    assert!(test.versions(cx).is_empty(), "those of the other one");

    // Its row says how many there are, and editing one begins with what it was made of.
    let words = test.words(cx);
    assert!(
        words.iter().any(|word| word.ends_with("3 versions")),
        "{words:?}"
    );
    test.press(cx, &["up"]);
    test.wait(cx);
    test.press(cx, &["down", "e"]);
    test.wait(cx);
    assert!(test.has_label(cx, "Editing v3"));
    assert_eq!(test.trim(cx), (3000, Some(6000)));
    assert_eq!(
        test.ask(cx, RecordingPlayer::duration),
        10 * SECOND,
        "all can be had back"
    );
}

/// The user's wish: a recording has no Save at all, only Export.
#[gpui_kit::test]
fn a_recording_is_only_exported_and_never_saved(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6)]);
    let own = names_in(&test.path("one"));
    let assert_no_save = |cx: &mut TestAppContext| {
        for id in ["save-version", "save-menu", "save-copy", "save-as"] {
            assert!(!test.has(cx, id), "{id}");
        }
        let words = test.words(cx);
        let mut saves = words.iter().filter(|word| {
            word.starts_with("Save") || word.starts_with("Replace") || word.contains("in place")
        });
        assert_eq!(saves.next(), None);
    };
    assert_no_save(cx);
    test.edit(cx);
    test.set(cx, 2, 6);
    assert_no_save(cx);
    assert!(test.has_label(cx, "Export\u{2026}"));
    // The button, both keys, and the menus of the recording and of a version ask the same.
    let ask: [&dyn Fn(&mut TestAppContext); 5] = [
        &|cx| test.click(cx, "export"),
        &|cx| test.press(cx, &["ctrl-s"]),
        &|cx| test.press(cx, &["ctrl-shift-s"]),
        &|cx| {
            let row = test.row(cx, 0);
            test.right_click(cx, row);
            assert_no_save(cx);
            test.click_label(cx, "Export\u{2026}");
        },
        &|cx| {
            test.act(cx, |window, cx| window.right_click(("version", 2_u32), cx));
            test.act(cx, |_, _| {});
            assert_no_save(cx);
            test.click_label(cx, "Export\u{2026}");
        },
    ];
    for (index, ask) in ask.iter().enumerate() {
        ask(cx);
        settle(cx, &format!("question {index}"), |cx| {
            test.act(cx, |_, _| {});
            test.has(cx, "export-form")
        });
        test.press(cx, &["escape"]);
        assert!(!test.has(cx, "export-form"), "{index}");
        test.wait(cx);
        test.give_keys(cx);
    }
    assert!(test.app.services.exports.list().is_empty());
    test.save(cx);
    assert_eq!(names_in(&test.path("one")), own);
    assert_eq!(test.edits("one").versions.len(), 1);
}

#[gpui_kit::test]
fn an_export_is_one_file_where_the_user_says(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 3)]);
    test.edit(cx);
    test.set(cx, 2, 3);
    test.press(cx, &["ctrl-s"]);
    settle(cx, "the question", |cx| test.has(cx, "export-form"));
    // The name is selected, so typing replaces it.
    test.press(cx, &["backspace", "enter"]);
    assert!(test.has(cx, "export-name"), "it needs a name");
    settle(cx, "the encoders", |cx| {
        test.act(cx, |_, _| {});
        !test.has_label(cx, "Trying which encoders work\u{2026}")
    });
    // Only what can really be written is there: this computer has no encoder for HEVC.
    test.click(cx, "export-codec");
    let codecs = [VideoCodec::H264, VideoCodec::Av1].map(VideoCodec::name);
    assert_eq!(test.menu(cx), codecs);
    test.click_label(cx, codecs[1]);
    test.click(cx, "export-format");
    assert_eq!(test.menu(cx), ["MP4", "MOV", "MKV"]);
    test.click_label(cx, "MKV");
    assert!(test.has_label(cx, "Frame rate: 60 fps, as recorded"));
    let films = test.films();
    test.click(cx, "export-name");
    test.export_to(cx, "Trip", &films);
    test.exported(cx);
    assert_eq!(names_in(&films), ["Trip.mkv"]);
    let made = test.app.writer.films();
    // Three videos of the recording in one, at its own rate, and what is kept of it.
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].0.pictures.len(), 60);
    assert_eq!(test.state(cx), KEPT);
    let is_there = test
        .player(cx)
        .read_with(cx, |player, _| player.focus_handle());
    test.act(cx, |window, _| assert!(is_there.is_focused(window)));

    // The next one begins with the same choice, and with another name nothing is overwritten.
    test.press(cx, &["ctrl-s"]);
    settle(cx, "the question", |cx| test.has(cx, "export-form"));
    test.act(cx, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("Trip", cx);
    });
    test.press(cx, &["enter"]);
    test.exported(cx);
    assert_eq!(names_in(&films), ["Trip (2).mkv", "Trip.mkv"]);
    let settings: PlaybackSettings = test.app.services.settings.get();
    assert_eq!(settings.export.film, FilmFormat::Mkv);
    assert_eq!(settings.export.codec, Some(VideoCodec::Av1));

    // A version is exported as it is.
    test.press(cx, &["escape"]);
    test.wait(cx);
    test.act(cx, |window, cx| window.right_click(("version", 2_u32), cx));
    test.act(cx, |_, _| {});
    test.click_label(cx, "Export\u{2026}");
    settle(cx, "the question", |cx| test.has(cx, "export-form"));
    test.press(cx, &["enter"]);
    test.exported(cx);
    assert!(names_in(&films).contains(&"one v2.mkv".to_owned()));
    assert_eq!(test.app.writer.films()[2].0.pictures.len(), 60);
    assert!(test.app.writer.asked().is_empty(), "no other file is made");
}

#[gpui_kit::test]
fn an_export_is_followed_and_cancelled_and_tried_again(cx: &mut TestAppContext) {
    let test = open_small(cx);
    test.edit(cx);
    test.set(cx, 2, 3);
    let films = test.films();
    test.app.writer.take_time(Duration::from_secs(600));
    test.press(cx, &["ctrl-s"]);
    test.export_to(cx, "Trip", &films);
    let has =
        |cx: &mut TestAppContext, part: &str| test.words(cx).iter().any(|word| word.contains(part));
    settle(cx, "the progress", |cx| has(cx, "Exporting: "));
    // It can be changed meanwhile, which changes nothing about what is exported.
    test.press(cx, &["x"]);
    assert_eq!(test.trim(cx), (0, None));
    test.press(cx, &["ctrl-z"]);
    test.click_label(cx, "Cancel");
    settle(cx, "the end", |cx| {
        !has(cx, "Exporting") && !has(cx, "Stopping")
    });
    assert!(names_in(&films).is_empty());

    test.app.writer.take_time(Duration::ZERO);
    let next = test.app.writer.films().len() + 1;
    test.app.writer.fail_at(next);
    test.press(cx, &["ctrl-s"]);
    test.export_to(cx, "Trip", &films);
    settle(cx, "the problem", |cx| {
        has(cx, "Not exported: \u{201c}Trip\u{201d}")
    });
    assert!(has(cx, "no space left"));
    assert!(names_in(&films).is_empty());
    test.app.writer.repair();
    test.click_label(cx, "Try again");
    test.exported(cx);
    assert_eq!(names_in(&films), ["Trip.mp4"]);
    assert!(!has(cx, "Not exported"));
}

#[gpui_kit::test]
fn versions_are_renamed_and_deleted(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6), (3, 6)]);

    test.click_version(cx, 2);
    let all = [
        "Play",
        "Edit this version",
        "Rename\u{2026}",
        "Export\u{2026}",
        "Show in folder",
        "Delete version\u{2026}",
    ];
    for key in ["shift-f10", "menu"] {
        test.press(cx, &[key]);
        assert_eq!(test.menu(cx), all, "{key}");
        test.press(cx, &["escape"]);
        assert!(test.menu(cx).is_empty());
    }
    // A right click selects it.
    test.act(cx, |window, cx| window.right_click(("version", 3_u32), cx));
    test.act(cx, |_, _| {});
    assert_eq!(test.menu(cx), all);
    assert_eq!(test.ask(cx, RecordingPlayer::version), Some(3));
    test.press(cx, &["escape"]);
    // The button beside the player has the rest.
    test.click(cx, "recording-menu");
    assert_eq!(test.menu(cx), all[2..]);
    test.press(cx, &["escape"]);

    test.click_version(cx, 2);
    test.press(cx, &["f2"]);
    assert!(test.has_label(cx, "Rename v2"));
    test.act(cx, |window, cx| {
        window.press("ctrl-a", cx);
        window.input("Short", cx);
        window.press("enter", cx);
    });
    settle(cx, "the name", |cx| {
        test.versions(cx)
            .iter()
            .any(|row| row.starts_with("v2: Short, "))
    });

    // Both keys and the menu ask, and Escape is no.
    test.wait(cx);
    test.click_version(cx, 2);
    test.press(cx, &["delete"]);
    assert!(test.has_label(cx, "Delete version"));
    test.press(cx, &["escape"]);
    assert!(test.path("one").join("versions/v2").exists());
    test.press(cx, &["delete"]);
    test.click_label(cx, "Delete version");
    settle(cx, "deleting", |_| {
        !test.path("one").join("versions/v2").exists()
    });
    settle(cx, "the list", |cx| test.versions(cx).len() == 1);
    test.wait(cx);
    assert_eq!(test.ask(cx, RecordingPlayer::version), None, "that is gone");

    // The whole recording, with what is left of them.
    let row = test.row(cx, 0);
    test.right_click(cx, row);
    test.click_label(cx, "Delete recording\u{2026}");
    let words = test.words(cx).join("\n");
    assert!(
        words.contains("This also deletes its other version."),
        "{words}"
    );
    test.click_label(cx, "Delete recording");
    settle(cx, "deleting", |_| !test.path("one").exists());
}

#[gpui_kit::test]
fn a_recording_that_is_being_exported_can_be_deleted(cx: &mut TestAppContext) {
    let test = open_small(cx);
    test.edit(cx);
    test.set(cx, 2, 3);
    test.app.writer.take_time(Duration::from_secs(600));
    test.press(cx, &["ctrl-s"]);
    test.export_to(cx, "Trip", &test.films());
    settle(cx, "the writer", |_| !test.app.writer.films().is_empty());
    let row = test.row(cx, 0);
    test.right_click(cx, row);
    test.click_label(cx, "Delete recording\u{2026}");
    let words = test.words(cx).join("\n");
    assert!(
        words.contains("What is being exported of it is given up."),
        "{words}"
    );
    test.click_label(cx, "Delete recording");
    settle(cx, "deleting", |_| !test.path("one").exists());
    test.save(cx);
    assert!(!test.path("one").exists(), "nothing is written again");
    assert!(!test.app.services.exports.is_busy());
}

#[gpui_kit::test]
fn changes_are_kept_without_a_question(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    test.press(cx, &["e"]);
    assert!(!is_editing(&test, cx) && !test.has(cx, "kept-changes"));
    test.edit(cx);
    test.set(cx, 2, 6);

    // Out of it, and what is played is the recording as it is, with a word about what is kept.
    test.press(cx, &["escape"]);
    assert!(!is_editing(&test, cx) && test.has(cx, "kept-changes"));
    test.click(cx, "go-on-editing");
    assert_eq!(test.trim(cx), (2000, Some(6000)));
    // On to another recording, and back.
    test.choose(cx, 1);
    assert_eq!(test.shown(cx), "two");
    test.save(cx);
    assert_eq!(test.edits("one").draft.start_ms, 2000);
    test.choose(cx, 0);
    assert!(test.has(cx, "kept-changes"));
    test.edit(cx);
    assert_eq!(test.trim(cx), (2000, Some(6000)));

    // Another page is no way out: everything is as it was afterwards.
    test.leave(cx);
    test.act(cx, |_, _| {});
    test.come_back(cx);
    test.wait(cx);
    assert!(is_editing(&test, cx));
    assert_eq!(test.trim(cx), (2000, Some(6000)));
}

#[gpui_kit::test]
fn quitting_keeps_the_changes(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    test.set(cx, 2, 6);
    test.press(cx, &["ctrl-q"]);
    settle(cx, "the end", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.windows().is_empty()
    });
    // The page is kept by the test, so only the end of the application is left.
    cx.quit();
    let draft = test.edits("one").draft;
    assert_eq!((draft.start_ms, draft.end_ms), (2000, Some(6000)));
}

#[gpui_kit::test]
fn quitting_asks_about_what_is_being_saved(cx: &mut TestAppContext) {
    let test = open_small(cx);
    test.edit(cx);
    test.set(cx, 2, 3);
    test.app.writer.take_time(Duration::from_secs(600));
    test.press(cx, &["ctrl-s"]);
    test.export_to(cx, "Trip", &test.films());
    settle(cx, "the writer", |_| !test.app.writer.films().is_empty());
    let question = "Something is still being saved";
    test.press(cx, &["ctrl-q"]);
    settle(cx, "the question", |cx| test.has_label(cx, question));
    let words = test.words(cx).join("\n");
    assert!(
        words.contains("Your recordings stay as they are."),
        "{words}"
    );
    test.click(cx, "stay");
    assert!(test.app.services.exports.is_busy() && !cx.windows().is_empty());
    // It fails while the application waits for it, so that stays.
    test.press(cx, &["ctrl-q"]);
    settle(cx, "the question", |cx| test.has_label(cx, question));
    test.click(cx, "save-first");
    test.click_label(cx, "Cancel");
    settle(cx, "the end", |_| !test.app.services.exports.is_busy());
    cx.executor().advance_clock(SECOND);
    cx.run_until_parked();
    assert!(
        !cx.windows().is_empty(),
        "nobody wanted it to end without the film"
    );

    test.press(cx, &["ctrl-s"]);
    test.export_to(cx, "Trip", &test.films());
    settle(cx, "the save", |_| test.app.services.exports.is_busy());
    test.press(cx, &["ctrl-q"]);
    settle(cx, "the question", |cx| test.has_label(cx, question));
    test.click(cx, "leave");
    settle(cx, "the end", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.windows().is_empty()
    });
}

#[gpui_kit::test]
fn what_was_changed_last_time_is_still_there(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let one = folder.path().join("recordings/one");
    write(&one, 1000, &split());
    let edits = EditsFile {
        draft: Edit {
            start_ms: 2000,
            ..Edit::default()
        },
        ..EditsFile::default()
    };
    std::fs::write(one.join(EDITS_FILE), serde_json::to_string(&edits).unwrap()).unwrap();
    let test = Test::open_folder(cx, folder, |backends| backends);
    test.wait(cx);
    assert!(!is_editing(&test, cx) && test.has(cx, "kept-changes"));
    test.give_keys(cx);
    test.press(cx, &["end"]);
    test.press(cx, &["home"]);
    test.at(cx, 0);
    test.click(cx, "go-on-editing");
    assert!(!test.has(cx, "kept-changes"));
    assert_eq!(test.trim(cx), (2000, None));
    test.press(cx, &["home"]);
    test.at(cx, 2000);
    test.press(cx, &["escape"]);
    assert!(test.has(cx, "kept-changes") && !is_editing(&test, cx));
    test.click(cx, "discard-changes");
    assert!(!test.has(cx, "kept-changes"));
    test.save(cx);
    assert_eq!(test.edits("one").draft, Edit::default());
}

#[gpui_kit::test]
fn a_narrow_window_has_everything_too(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6)]);
    cx.simulate_window_resize(test.window, size(px(620.0), px(1300.0)));
    test.click_first_row(cx);
    test.edit(cx);
    test.set(cx, 2, 6);
    let list = test.bounds(cx, "recordings");
    for id in ["timeline", "edit-bar", "export", "end-editing", "zoom-in"] {
        let bounds = test.bounds(cx, id);
        assert!(
            bounds.left() >= list.left() && bounds.right() <= list.right(),
            "{id}"
        );
    }
    test.press(cx, &["ctrl-z", "ctrl-z", "escape"]);
    // The recording's own row closes it, so the original is in the list as well.
    let rows = test.versions(cx);
    assert!(rows[1].starts_with("Original, 0:10"), "{rows:?}");
    test.click_version(cx, 1);
    assert_eq!(test.ask(cx, RecordingPlayer::version), None);
    test.act(cx, |window, cx| window.right_click(("version", 1_u32), cx));
    test.act(cx, |_, _| {});
    assert_eq!(test.menu(cx)[0], "Play");
    test.press(cx, &["escape"]);
    test.click_version(cx, 2);
    assert_eq!(test.ask(cx, RecordingPlayer::duration), 4 * SECOND);

    // Closing the row is a way out, too, and asks nothing.
    test.edit(cx);
    test.press(cx, &["x"]);
    test.click_first_row(cx);
    test.page
        .read_with(cx, |page, _| assert!(page.recording_player().is_none()));
}

#[gpui_kit::test]
fn a_sound_alone_is_trimmed_too(cx: &mut TestAppContext) {
    let made = Made {
        sounds: &["Microphone"],
        ..Made::default()
    };
    let test = Test::open(cx, &[("one", made)]);
    test.app.media.set_others(sounds());
    settle(cx, "the player", |cx| test.has(cx, "transport"));
    settle(cx, "the length", |cx| {
        test.ask(cx, RecordingPlayer::duration) == 10 * SECOND
    });
    test.give_keys(cx);
    settle(cx, "the editor", |cx| {
        if !is_editing(&test, cx) {
            test.press(cx, &["e"]);
        }
        test.has(cx, "timeline")
    });
    assert!(test.has_label(cx, "Microphone"));
    test.press(cx, &["shift-right", "i"]);
    assert_eq!(test.trim(cx), (1000, None));
    let saved: Value = {
        test.save(cx);
        serde_json::to_value(test.edits("one").draft).unwrap()
    };
    assert_eq!(saved["start_ms"], 1000);
}

/// The place of an edge may be out of sight, but the keys go on working.
#[gpui_kit::test]
fn an_edge_out_of_view_keeps_the_keys(cx: &mut TestAppContext) {
    let test = open(cx);
    test.edit(cx);
    test.press(cx, &["right"]);
    test.at(cx, 5000);
    let at = test.center(cx, "trim-start");
    test.act(cx, |window, cx| {
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    // What is seen now is around the time that is played.
    test.press(cx, &["=", "=", "="]);
    let player = test.player(cx);
    let timeline = player.read_with(cx, |player, _| player.timeline().unwrap());
    let seen = |cx: &mut TestAppContext| timeline.read_with(cx, |timeline, _| timeline.seen());
    assert!(seen(cx).start > SECOND, "{:?}", seen(cx));
    test.act(cx, |_, _| {});

    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["space", "ctrl-z"]);
    assert!(!test.ask(cx, RecordingPlayer::is_playing));
    // Its own keys, too, and they bring it back.
    test.press(cx, &["shift-right"]);
    assert_eq!(test.trim(cx), (1000, None));
    assert!(seen(cx).contains(&SECOND), "{:?}", seen(cx));
    test.press(cx, &["x"]);
    assert_eq!(test.trim(cx), (0, None));
    test.press(cx, &["escape"]);
    assert!(!is_editing(&test, cx));
}

#[gpui_kit::test]
fn the_row_and_its_original_have_a_keyboard_each(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6)]);
    cx.simulate_window_resize(test.window, size(px(620.0), px(1300.0)));
    test.click_first_row(cx);
    test.wait(cx);
    // The arrows go through the versions and end at the original.
    test.click_version(cx, 2);
    test.press(cx, &["up"]);
    test.wait(cx);
    assert_eq!(test.ask(cx, RecordingPlayer::version), None);
    test.press(cx, &["down"]);
    test.wait(cx);
    assert_eq!(test.ask(cx, RecordingPlayer::version), Some(2));
    test.press(cx, &["up"]);
    test.wait(cx);
    // The row of the recording is before it, and closes it.
    test.press(cx, &["shift-tab", "enter"]);
    test.page
        .read_with(cx, |page, _| assert!(page.recording_player().is_none()));
}

/// A version with a trim, and a recording that is open with changes from another time that count for the original.
fn with_leftover(cx: &mut TestAppContext) -> Test {
    let test = open_with(cx, &[(2, 6)]);
    test.choose(cx, 1);
    test.save(cx);
    let mut edits = test.edits("one");
    (edits.base, edits.draft.start_ms, edits.draft.end_ms) = (None, 4000, Some(6000));
    let file = test.path("one").join(EDITS_FILE);
    std::fs::write(file, serde_json::to_string(&edits).unwrap()).unwrap();
    test.choose(cx, 0);
    assert!(test.has(cx, "kept-changes"));
    test
}

#[gpui_kit::test]
fn changes_from_another_time_are_asked_about_before_something_else_is_edited(
    cx: &mut TestAppContext,
) {
    const QUESTION: &str = "Discard the changes to the original?";
    let test = with_leftover(cx);
    test.click_version(cx, 2);
    test.give_keys(cx);
    test.press(cx, &["e"]);
    assert!(test.has_label(cx, QUESTION) && !is_editing(&test, cx));
    test.press(cx, &["escape"]);
    assert!(!is_editing(&test, cx) && test.has(cx, "kept-changes"));
    assert_eq!(test.trim(cx), (4000, Some(6000)));
    // The menu of the version asks as well.
    test.act(cx, |window, cx| window.right_click(("version", 2_u32), cx));
    test.act(cx, |_, _| {});
    test.click_label(cx, "Edit this version");
    assert!(test.has_label(cx, QUESTION));
    test.click_label(cx, "Discard them");
    settle(cx, "the editor", |cx| is_editing(&test, cx));
    assert!(test.has_label(cx, "Editing v2"));
    assert_eq!(test.trim(cx), (2000, Some(6000)));
    test.save(cx);
    let edits = test.edits("one");
    assert_eq!((edits.base, edits.draft.start_ms), (Some(2), 2000));
}

#[gpui_kit::test]
fn what_is_for_the_same_is_gone_on_with(cx: &mut TestAppContext) {
    let test = with_leftover(cx);
    test.give_keys(cx);
    test.press(cx, &["e"]);
    assert!(is_editing(&test, cx) && !test.has_label(cx, "Discard them"));
    assert_eq!(test.trim(cx), (4000, Some(6000)));
}

#[gpui_kit::test]
fn a_deleted_version_leaves_no_changes(cx: &mut TestAppContext) {
    let test = open_with(cx, &[(2, 6), (3, 6)]);
    let delete = |cx: &mut TestAppContext, number: u32| {
        let left = test.versions(cx).len() - 1;
        test.act(cx, |window, cx| window.right_click(("version", number), cx));
        test.act(cx, |_, _| {});
        test.click_label(cx, "Delete version\u{2026}");
        test.click_label(cx, "Delete version");
        settle(cx, "the list", |cx| test.versions(cx).len() == left);
        test.wait(cx);
    };
    test.click_version(cx, 2);
    delete(cx, 2);
    assert!(!test.has(cx, "kept-changes"));

    // The same while it is edited.
    test.click_version(cx, 3);
    test.edit(cx);
    assert!(test.has_label(cx, "Editing v3"));
    delete(cx, 3);
    assert!(!is_editing(&test, cx) && !test.has(cx, "kept-changes"));
    test.edit(cx);
    assert!(test.has_label(cx, "Editing the original"));
    assert_eq!(test.trim(cx), (0, None));
    test.save(cx);
    let edits = test.edits("one");
    assert_eq!((edits.base, edits.draft), (None, Edit::default()));
}

#[gpui_kit::test]
fn nothing_left_cannot_be_exported(cx: &mut TestAppContext) {
    let made = Made {
        videos: &[("Wide", (1920, 1080))],
        ..Made::default()
    };
    let test = Test::open(cx, &[("one", made)]);
    test.edit(cx);
    let can = |cx: &mut TestAppContext| {
        let mut can = None;
        test.act(cx, |window, _| {
            can = Some(window.find("export").disabled() != Some(true));
        });
        can.unwrap()
    };
    assert!(can(cx));
    test.click_label(cx, "Effects");
    test.act(cx, |window, cx| window.click(("effect", 1_usize), cx));
    test.click(cx, "include");
    assert!(!can(cx));
    test.give_keys(cx);
    test.press(cx, &["ctrl-s"]);
    assert!(!test.has(cx, "export-form"));
}
