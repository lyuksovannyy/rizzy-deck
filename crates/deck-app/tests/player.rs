//! Watches made-up recordings on the page Media: with keys, clicks and drags on a window that is laid out
//! but not shown. The files are read by a stand-in, and the sound goes nowhere.

#[path = "support/player.rs"]
mod support;

use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_recorder::RecorderError;
use deck_recorder::takes::fake::{Asked, FakeFile};
use deck_recorder::takes::{LayoutMode, StageRect, VIEW_FILE};
use gpui_kit::test::{ElementSnapshot, TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    App, AppContext as _, MouseButton, Role, ScrollDelta, TestAppContext, point, px, size,
};
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::media::player::keys::Press;
use rizzy_deck::services::headless::settle;
use rizzy_deck::services::{
    Backends, Diagnostic, PlaybackSettings, PlaybackSystem, ServiceId, SilentOutput,
};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::{Made, SCREENS, Test, split, write};

fn near(a: StageRect, b: StageRect) {
    let far = [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height];
    assert!(far.iter().all(|far| far.abs() < 1.5), "{a:?} is not {b:?}");
}

#[gpui_kit::test]
fn a_recording_shows_its_first_picture_and_plays_when_told(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    assert!(!test.ask(cx, RecordingPlayer::is_playing));
    assert_eq!(test.app.speaker.opened(), 0, "nothing opens a sound output");
    assert_eq!(test.names(cx), ["Wide", "Left", "Right"]);

    // Space on the row in the list plays what it shows.
    test.click_first_row(cx);
    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    settle(cx, "sound", |cx| {
        test.app.speaker.advance(Duration::from_millis(10));
        test.position(cx) > Duration::from_millis(500)
    });
    test.click(cx, "play");
    assert!(!test.ask(cx, RecordingPlayer::is_playing));

    // The next one starts from its own beginning, without playing.
    test.press(cx, &["down"]);
    // The keyboard was on the button.
    assert_eq!(test.ask(cx, |player| player.folder_name()), "one");
    test.click_first_row(cx);
    test.press(cx, &["down"]);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "two");
    assert!(!test.ask(cx, RecordingPlayer::is_playing));
    assert_eq!(test.position(cx), Duration::ZERO);
}

#[gpui_kit::test]
fn the_keys_go_to_other_times(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["right"]);
    test.at(cx, 5000);
    test.press(cx, &["shift-left"]);
    test.at(cx, 4000);
    test.press(cx, &["n"]);
    test.at(cx, 6000);
    test.press(cx, &["p"]);
    test.at(cx, 2000);
    test.press(cx, &["home"]);
    test.at(cx, 0);
    test.press(cx, &[".", "."]);
    test.at(cx, 33);
    test.press(cx, &[","]);
    test.at(cx, 17);
    test.press(cx, &["end"]);
    test.at(cx, 10_000);
    test.press(cx, &["m"]);
    assert!(test.has_label(cx, "Unmute"));
    test.save(cx);
    let settings: PlaybackSettings = test.app.services.settings.get();
    assert!(settings.is_muted);

    // The bar, by pointer.
    let bar = test.bounds(cx, "time");
    let at = |share: f32| point(bar.left() + bar.size.width * share, bar.center().y);
    test.drag(cx, at(0.2), at(0.5));
    test.at(cx, 5000);
}

#[gpui_kit::test]
fn the_layout_is_picked_and_kept(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    let spiral = test.place(cx, "Wide");
    let size = test.ask(cx, RecordingPlayer::stage_size);
    assert!(size.width > 400.0 && size.height > 200.0, "{size:?}");
    let mut seen = vec![spiral];
    for mode in ["Rows", "Grid", "Side by side"] {
        test.pick_layout(cx, mode);
        let label = format!("Layout: {mode}");
        assert!(test.has_label(cx, &label), "{label}");
        let place = test.place(cx, "Wide");
        assert!(place.width > 0.0);
        seen.push(place);
    }
    // Grid and side by side are not the same as the biggest at the top.
    assert!(seen[2].width < seen[0].width && seen[3].width < seen[0].width);
    test.save(cx);
    assert_eq!(test.saved_view("one")["layout"], "side_by_side");
    // Another one without a layout of its own is shown like that, too, and has no file.
    test.click_label(
        cx,
        &test
            .page
            .read_with(cx, |page, _| page.recording_titles().unwrap()[1].clone()),
    );
    test.wait(cx);
    assert_eq!(
        test.ask(cx, RecordingPlayer::layout_mode),
        LayoutMode::SideBySide
    );
    assert!(!test.path("two").join(VIEW_FILE).exists());
}

#[gpui_kit::test]
fn a_custom_layout_is_made_by_hand_and_comes_back(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    let before = test.place(cx, "Left");
    let stage = test.bounds(cx, "recording-stage");
    test.pick_layout(cx, "Custom");
    assert_eq!(test.bounds(cx, "recording-stage"), stage);
    assert!(test.has(cx, "arrange-bar"));
    // Nothing moves by itself.
    near(test.place(cx, "Left"), before);

    let video = test.bounds(cx, "video-Left").center();
    test.drag(cx, video, video + point(px(30.0), px(-40.0)));
    let moved = StageRect {
        x: before.x + 30.0,
        y: before.y - 40.0,
        ..before
    };
    near(test.place(cx, "Left"), moved);
    assert_eq!(test.names(cx).last().unwrap(), "Left", "it is on top");

    // Its corner, which keeps the shape.
    let corner = test.bounds(cx, "place-handle+1+1").center();
    test.drag(cx, corner, corner + point(px(-64.0), px(-36.0)));
    let small = test.place(cx, "Left");
    assert!(
        (small.width - (before.width - 64.0)).abs() < 2.0,
        "{small:?}"
    );
    let shape = small.width / small.height;
    assert!((shape - 16.0 / 9.0).abs() < 0.02, "{small:?}");

    test.press(cx, &["right", "shift-down"]);
    let nudged = StageRect {
        x: small.x + 1.0,
        y: small.y + 10.0,
        ..small
    };
    near(test.place(cx, "Left"), nudged);
    test.press(cx, &["="]);
    assert!(test.place(cx, "Left").width > nudged.width + 9.0);
    test.press(cx, &["-"]);

    // Escape gives up the selection, then ends it.
    test.press(cx, &["escape"]);
    assert!(!test.has(cx, "place-handle+1+1") && test.has(cx, "arrange-bar"));
    test.press(cx, &["escape"]);
    assert!(!test.has(cx, "arrange-bar"));
    test.save(cx);
    assert_eq!(test.saved_view("one")["layout"], "custom");

    // Away and back, and in the next run of the program.
    test.pick_layout(cx, "Grid");
    test.pick_layout(cx, "Custom");
    assert!(!test.has(cx, "arrange-bar"), "it is there already");
    near(test.place(cx, "Left"), nudged);
    test.save(cx);
    let Test { app, folder, .. } = test;
    cx.update(|cx| {
        cx.windows().into_iter().for_each(|window| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        })
    });
    cx.run_until_parked();
    drop(app);
    let mut cx = TestAppContext::single();
    let cx = &mut cx;
    let test = Test::open_folder(cx, folder, |backends| backends);
    test.wait(cx);
    near(test.place(cx, "Left"), nudged);

    test.click(cx, "arrange");
    test.click(cx, "reset-custom");
    near(test.place(cx, "Left"), before);
}

#[gpui_kit::test]
fn a_custom_layout_can_be_the_usual_one(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    let video = test.bounds(cx, "video-Wide").center();
    test.drag(cx, video, video + point(px(0.0), px(25.0)));
    let moved = test.place(cx, "Wide");
    test.click(cx, "use-for-others");
    test.click(cx, "stop-arranging");
    test.save(cx);
    test.click_label(
        cx,
        &test
            .page
            .read_with(cx, |page, _| page.recording_titles().unwrap()[1].clone()),
    );
    test.wait(cx);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "two");
    near(test.place(cx, "Wide"), moved);
}

#[gpui_kit::test]
fn nothing_is_muted_while_its_button_is_away(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    test.give_keys(cx);
    assert!(test.has(cx, "arrange-bar") && !test.has(cx, "mute"));
    test.press(cx, &["m"]);
    assert!(!test.is_muted(cx));
    test.click(cx, "stop-arranging");
    test.press(cx, &["m"]);
    assert!(test.is_muted(cx) && test.has_label(cx, "Unmute"));
}

#[gpui_kit::test]
fn quitting_ends_what_plays(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["space"]);
    settle(cx, "sound", |_| test.app.speaker.waiting() > 0);
    assert!(test.app.speaker.is_open() && test.app.media.open_streams() > 0);
    test.app.services.shutdown();
    assert!(!test.app.speaker.is_open());
    assert_eq!(test.app.media.open_streams(), 0);
    // What the page still draws or is told changes nothing.
    test.press(cx, &["space", "m"]);
    assert!(!test.app.speaker.is_open());
}

#[gpui_kit::test]
fn a_closed_row_says_how_many_people_there_were(cx: &mut TestAppContext) {
    let call = |people| Made { people, ..split() };
    let test = Test::open(
        cx,
        &[
            ("one", call(&["Ada", "Grace"])),
            ("two", call(&["Ada"])),
            ("three", split()),
        ],
    );
    cx.simulate_window_resize(test.window, size(px(620.0), px(1100.0)));
    test.act(cx, |_, _| {});
    let lines = |cx: &mut TestAppContext| {
        let mut found = Vec::new();
        test.act(cx, |window, _| {
            let all = window.find_all(("recording-facts", 0usize)).into_iter();
            found = all
                .map(|line| line.label().unwrap_or_default().to_owned())
                .collect::<Vec<_>>();
        });
        found
    };
    let closed = lines(cx);
    assert!(closed[0].ends_with("2 people"), "{closed:?}");
    assert!(closed[1].ends_with("1 person"), "{closed:?}");
    assert!(closed[2].ends_with("files"), "{closed:?}");
    // There they are named.
    test.click_first_row(cx);
    let open = lines(cx);
    assert!(open[0].ends_with("files"), "{open:?}");
}

#[gpui_kit::test]
fn what_is_arranged_belongs_to_the_recording(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    test.click(cx, "use-for-others");
    test.click(cx, "stop-arranging");
    // This one has the custom layout only because it is the usual one.
    test.choose(cx, 1);
    test.click(cx, "arrange");
    let video = test.bounds(cx, "video-Left").center();
    test.drag(cx, video, video + point(px(30.0), px(-40.0)));
    let moved = test.place(cx, "Left");
    test.choose(cx, 0);
    test.pick_layout(cx, "Grid");
    test.choose(cx, 1);
    near(test.place(cx, "Left"), moved);
    test.save(cx);
    assert_eq!(test.saved_view("two")["layout"], "custom");
}

#[gpui_kit::test]
fn escape_gives_up_a_drag_that_was_saved_half_way(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    test.save(cx);
    let (before, saved) = (test.place(cx, "Left"), test.saved_view("one"));
    let video = test.bounds(cx, "video-Left").center();
    let to = video + point(px(30.0), px(-40.0));
    test.act(cx, |window, cx| {
        window.pointer_move(video, None, cx);
        window.pointer_down(video, MouseButton::Left, cx);
        window.pointer_move(to, Some(MouseButton::Left), cx);
    });
    test.save(cx);
    assert_ne!(test.saved_view("one"), saved);
    test.press(cx, &["escape"]);
    test.act(cx, |window, cx| {
        window.pointer_up(to, MouseButton::Left, cx);
    });
    near(test.place(cx, "Left"), before);
    test.save(cx);
    assert_eq!(test.saved_view("one"), saved);
}

#[gpui_kit::test]
fn a_video_grows_where_the_custom_layout_begins(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    test.give_keys(cx);
    for (key, name) in [("2", "Left"), ("3", "Right")] {
        let before = test.place(cx, name);
        test.press(cx, &[key, "="]);
        let after = test.place(cx, name);
        assert!((after.width - before.width - 10.0).abs() < 0.1, "{name}");
    }
}

#[gpui_kit::test]
fn a_new_recording_does_not_stop_the_one_that_plays(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    // Nobody clicked its row: it was the first of the list.
    test.click(cx, "play");
    settle(cx, "sound", |cx| {
        test.app.speaker.advance(Duration::from_millis(10));
        test.position(cx) > Duration::from_millis(300)
    });
    write(&test.path("new"), 2_000_000, &split());
    test.look_again(cx, 2);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "one");
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    assert!(test.position(cx) > Duration::from_millis(300));
}

#[gpui_kit::test]
fn an_unused_player_shows_the_newest(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    write(&test.path("new"), 2_000_000, &split());
    test.look_again(cx, 2);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "new");
}

#[gpui_kit::test]
fn the_window_leaves_full_screen_with_the_player(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["f"]);
    assert!(test.fills_screen(cx));
    // The recording goes, and another one takes its place.
    std::fs::remove_dir_all(test.path("one")).unwrap();
    test.look_again(cx, 1);
    test.wait(cx);
    assert!(!test.fills_screen(cx) && !test.has(cx, "full-screen"));

    // Escape first leaves full screen, then shows all videos.
    test.give_keys(cx);
    test.press(cx, &["1", "f", "escape"]);
    assert!(!test.fills_screen(cx));
    assert_eq!(test.names(cx), ["Wide"]);
    test.press(cx, &["escape"]);
    assert_eq!(test.names(cx).len(), 3);

    // Somebody else has made the window fill the screen, so it stays.
    test.act(cx, |window, _| window.toggle_fullscreen());
    test.press(cx, &["f"]);
    assert!(test.has(cx, "full-screen"));
    test.press(cx, &["escape"]);
    assert!(test.fills_screen(cx) && !test.has(cx, "full-screen"));
}

#[gpui_kit::test]
fn a_key_that_is_held_goes_back_and_forth_only_once(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    let player = test.player(cx);
    let hold = |cx: &mut TestAppContext, press: Press| {
        test.act(cx, |window, cx| {
            for is_held in [false, true, true, true] {
                let is_taken =
                    player.update(cx, |player, cx| player.press(press, is_held, window, cx));
                assert!(is_taken);
            }
        });
    };
    hold(cx, Press::Video(1));
    assert_eq!(test.names(cx), ["Left"]);
    hold(cx, Press::Mute);
    assert!(test.has_label(cx, "Unmute"));
    hold(cx, Press::FullScreen);
    assert!(test.has(cx, "full-screen"));
    hold(cx, Press::Back);
    assert!(!test.has(cx, "full-screen"));
    assert_eq!(test.names(cx), ["Left"], "one step only");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_folder_that_cannot_be_written_is_said_once(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    let one = test.path("one");
    let allow = |mode| std::fs::set_permissions(&one, PermissionsExt::from_mode(mode)).unwrap();
    allow(0o555);
    if std::fs::write(one.join("x"), "").is_ok() {
        // The administrator may write everywhere.
        return;
    }
    test.click_label(cx, "Mute Music");
    test.save(cx);
    settle(cx, "the note", |cx| test.has(cx, "not-kept"));
    test.click_label(cx, "Unmute Music");
    test.save(cx);
    allow(0o755);
    test.act(cx, |window, _| {
        assert_eq!(window.find_all("not-kept").len(), 1);
    });
    assert!(!one.join(VIEW_FILE).exists());
}

#[gpui_kit::test]
fn one_video_can_be_shown_alone(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    let small = test.place(cx, "Right");
    test.click(cx, "video-Right");
    assert_eq!(test.names(cx), ["Right"]);
    assert!(test.place(cx, "Right").width > small.width * 1.5);
    let escape = "Escape".parse::<Shortcut>().unwrap();
    let escape = escape.display_for(Platform::current());
    assert_eq!(
        test.label(cx, "stage-alone"),
        format!("Only Right is shown. {escape} shows all.")
    );
    test.wait(cx);
    test.press(cx, &["escape"]);
    assert_eq!(test.names(cx).len(), 3);
    // By number, the biggest being the first.
    test.press(cx, &["1"]);
    assert_eq!(test.names(cx), ["Wide"]);
    test.press(cx, &["2"]);
    assert_eq!(test.names(cx), ["Left"]);
    test.press(cx, &["0"]);
    assert_eq!(test.names(cx).len(), 3);
    // Space plays, although a video was clicked.
    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    assert_eq!(test.names(cx).len(), 3);
    test.press(cx, &["f"]);
    assert!(test.ask(cx, RecordingPlayer::is_full_screen) && test.has(cx, "full-screen"));
    test.press(cx, &["2"]);
    // Escape leaves full screen first.
    assert_eq!(
        test.label(cx, "stage-alone"),
        "Only Left is shown. 0 shows all."
    );
    test.press(cx, &["0", "escape"]);
    assert!(!test.has(cx, "full-screen"));
}

#[gpui_kit::test]
fn videos_and_sounds_are_turned_on_and_off(cx: &mut TestAppContext) {
    let made = Made {
        program: Some((1920, 1080)),
        ..split()
    };
    let test = Test::open(cx, &[("one", made)]);
    test.wait(cx);
    // The single sources are in the composed video already.
    assert_eq!(test.names(cx), ["Whole scene"]);
    assert!(!test.has(cx, "stage-alone"));
    test.click_label(cx, "Show Left");
    assert_eq!(test.names(cx), ["Whole scene", "Left"]);
    test.click_label(cx, "Hide Whole scene");
    assert_eq!(test.names(cx), ["Left"]);
    test.click_label(cx, "Hide Left");
    assert!(test.has(cx, "player-message"));
    settle(cx, "nothing to decode", |_| {
        test.app.media.open_streams() == 0
    });
    test.click_label(cx, "Show Whole scene");
    test.click_label(cx, "Mute Whole mix");
    test.click_label(cx, "Unmute Microphone");
    let view = test.ask(cx, |player| player.view().clone());
    assert!(view.track("program/0").is_muted);
    assert_eq!(view.track("Microphone").is_shown, Some(true));
    test.save(cx);
    let saved = test.saved_view("one");
    assert_eq!(saved["tracks"]["Microphone"]["is_shown"], true);
    assert!(saved["tracks"].get("Left").is_none(), "{saved}");
    // The files are opened with another program.
    test.click_label(cx, "Open the file of Left");
    let opened = test.app.opened.list();
    assert!(
        Path::new(&opened[0]).ends_with("one/Left.mkv"),
        "{opened:?}"
    );
}

#[gpui_kit::test]
fn only_the_player_is_drawn_for_new_pictures(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["space"]);
    let play = |cx: &mut TestAppContext, to: u64| {
        settle(cx, "sound", |cx| {
            test.app.speaker.advance(Duration::from_millis(10));
            // Draws only what has changed, unlike the other steps of a test.
            cx.update_window(test.window, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
            test.position(cx) > Duration::from_millis(to)
        });
    };
    play(cx, 500);
    let renders = |cx: &TestAppContext| test.page.read_with(cx, MediaPage::list_renders);
    let before = renders(cx);
    assert!(before > 0);
    play(cx, 1500);
    assert_eq!(renders(cx), before);
}

#[gpui_kit::test]
fn away_from_the_list_nothing_plays_and_no_file_is_open(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["right", "space"]);
    test.leave(cx);
    test.act(cx, |_, _| {});
    settle(cx, "closed files", |_| test.app.media.open_streams() == 0);
    assert!(!test.ask(cx, RecordingPlayer::is_playing));
    let at = test.position(cx);
    assert!(at >= Duration::from_secs(5));
    test.come_back(cx);
    test.wait(cx);
    assert_eq!(test.position(cx), at);
    assert!(!test.ask(cx, RecordingPlayer::is_playing));
}

#[gpui_kit::test]
fn a_recording_that_is_watched_can_be_deleted(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    settle(cx, "the previews", |cx| {
        test.act(cx, |_, _| {});
        test.preview(cx, "one").is_some() && test.preview(cx, "two").is_some()
    });
    // Something is about to be saved into the folder.
    test.click_label(cx, "Mute Music");
    test.click(cx, "recording-menu");
    test.click_label(cx, "Delete recording\u{2026}");
    test.click_label(cx, "Delete recording");
    settle(cx, "deleting", |_| !test.path("one").exists());
    // Nor do pictures of it stay in the cache. Only the other one has some.
    let cache = test.app.services.paths.cache_dir.join("recording-previews");
    settle(cx, "deleting the preview", |_| {
        std::fs::read_dir(&cache).map_or(0, |files| files.count()) <= 1
    });
    test.save(cx);
    assert!(!test.path("one").exists(), "it was written again");
    test.wait(cx);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "two");
}

#[gpui_kit::test]
fn a_preview_jumps_on_by_a_tenth_every_second(cx: &mut TestAppContext) {
    let sounds = Made {
        sounds: &["Microphone"],
        ..Made::default()
    };
    let test = Test::open(cx, &[("one", split()), ("sounds", sounds)]);
    let ready = |cx: &mut TestAppContext| {
        settle(cx, "the previews", |cx| {
            test.act(cx, |_, _| {});
            test.preview(cx, "one").is_some() && test.preview(cx, "sounds").is_some()
        });
    };
    ready(cx);
    assert_eq!(test.preview(cx, "sounds"), Some(Err("Sound only")));
    let Some(Ok(first)) = test.preview(cx, "one") else {
        panic!("no pictures");
    };
    let second = |cx: &TestAppContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };
    for step in 1..=12 {
        second(cx);
        let wanted = (first + step) % 10;
        assert_eq!(test.preview(cx, "one"), Some(Ok(wanted)), "second {step}");
    }
    // Away from the list it stands still and lets go of its pictures.
    test.leave(cx);
    second(cx);
    assert_eq!(test.preview(cx, "one"), None);
    let made = |test: &Test| {
        let asked = test.app.media.asked();
        let asked = asked.iter();
        asked
            .filter(|asked| matches!(asked, Asked::KeyPictures(ask) if ask.every == Duration::from_secs(1)))
            .count()
    };
    let before = made(&test);
    test.come_back(cx);
    ready(cx);
    assert!(matches!(test.preview(cx, "one"), Some(Ok(_))));
    assert_eq!(made(&test), before, "they were kept in the cache");
}

#[gpui_kit::test]
fn only_what_can_be_seen_has_a_preview(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..60).map(|n| format!("{n:02}")).collect();
    let one = || Made {
        videos: &SCREENS[..1],
        ..Made::default()
    };
    let recordings: Vec<_> = names.iter().map(|name| (&**name, one())).collect();
    let test = Test::open(cx, &recordings);
    settle(cx, "the first preview", |cx| {
        test.act(cx, |_, _| {});
        matches!(test.preview(cx, "00"), Some(Ok(_)))
    });
    assert_eq!(test.preview(cx, "59"), None);
    let down = ScrollDelta::Pixels(point(px(0.0), px(-50_000.0)));
    test.act(cx, |window, cx| window.scroll("recordings", down, cx));
    // Two are made at a time, so those around it may come later.
    settle(cx, "the last previews", |cx| {
        test.act(cx, |_, _| {});
        let is_ready = |name: &&String| matches!(test.preview(cx, name), Some(Ok(_)));
        test.preview(cx, "59").is_some() && names.iter().filter(is_ready).count() >= 12
    });
    assert_eq!(test.preview(cx, "00"), None);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    // One that is nearly on the screen is ready, but waits.
    let nearly = (0..60).rev().map(|n| format!("{n:02}"));
    let shown: Vec<_> = nearly.filter_map(|name| test.preview(cx, &name)).collect();
    let moved = shown
        .iter()
        .filter(|shown| matches!(shown, Ok(n) if *n > 0));
    let moved = moved.count();
    assert!(moved > 3 && moved < shown.len(), "{shown:?}");
}

#[gpui_kit::test]
fn without_ffmpeg_it_says_so_until_there_is_one(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    write(&folder.path().join("recordings/one"), 1000, &split());
    let is_there = Arc::new(AtomicBool::new(false));
    let looks = is_there.clone();
    let test = Test::open_folder(cx, folder, |backends| {
        let usual = backends.playback.unwrap();
        let media = usual.media.clone();
        let media = move || match looks.load(Ordering::Relaxed) {
            true => media(),
            false => Err(RecorderError::FfmpegMissing {
                hint: "Install it.".into(),
            }),
        };
        Backends {
            playback: Some(PlaybackSystem {
                media: Arc::new(media),
                writer: usual.writer,
                sound: Arc::new(|| Box::new(SilentOutput::new("A test."))),
                still: usual.still,
            }),
            ..backends
        }
    });
    let diagnostics = &test.app.services.diagnostics;
    let problem = "Recording needs ffmpeg, which was not found.";
    diagnostics.report(Diagnostic::warning(ServiceId::Recorder, "ffmpeg", problem));
    settle(cx, "the note", |cx| {
        test.has_label(cx, "Playing recordings needs ffmpeg")
    });
    settle(cx, "the placeholder", |cx| {
        test.preview(cx, "one") == Some(Err("Needs ffmpeg"))
    });
    // The files are listed, and can be opened.
    test.click_label(cx, "Open the file of Wide");
    assert_eq!(test.app.opened.list().len(), 1);
    assert!(!test.has(cx, "transport"));
    // Nothing would show that the next recording is silent.
    test.give_keys(cx);
    test.press(cx, &["m"]);
    assert!(!test.is_muted(cx));

    is_there.store(true, Ordering::Relaxed);
    diagnostics.clear(ServiceId::Recorder, "ffmpeg");
    test.wait(cx);
    settle(cx, "the preview", |cx| {
        matches!(test.preview(cx, "one"), Some(Ok(_)))
    });
}

#[gpui_kit::test]
fn a_broken_video_does_not_stop_the_others(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let one = folder.path().join("recordings/one");
    write(&one, 1000, &split());
    std::fs::remove_file(one.join("Music.flac")).unwrap();
    let test = Test::open_folder(cx, folder, |backends| backends);
    let broken = FakeFile {
        broken: Some("moov atom not found".into()),
        ..FakeFile::video(1920, 1080)
    };
    test.app.media.add(one.join("Left.mkv"), broken);
    // It was opened before that was known.
    test.leave(cx);
    test.act(cx, |_, _| {});
    test.come_back(cx);
    settle(cx, "the problem", |cx| {
        let mut found = false;
        test.act(cx, |window, _| {
            found = window.try_find(("track-problem", 1usize)).is_some();
        });
        found
    });
    assert!(test.has(cx, "missing-files"));
    assert!(test.has(cx, "video-Wide"));
}

#[gpui_kit::test]
fn in_a_narrow_window_the_player_is_in_the_opened_row(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    cx.simulate_window_resize(test.window, size(px(620.0), px(1100.0)));
    test.act(cx, |_, _| {});
    let has_player = |cx: &TestAppContext| {
        test.page
            .read_with(cx, |page, _| page.recording_player().is_some())
    };
    assert!(!has_player(cx), "nothing is opened by itself there");
    test.click_first_row(cx);
    test.wait(cx);
    let stage = test.bounds(cx, "recording-stage");
    let list = test.bounds(cx, "recordings");
    assert!(stage.size.height > px(150.0), "{stage:?}");
    assert!(stage.left() >= list.left() && stage.right() <= list.right());
    assert!(test.has(cx, "tracks") && test.has(cx, "transport"));
}

#[gpui_kit::test]
fn a_recording_of_a_phone_has_a_preview_too(cx: &mut TestAppContext) {
    let made = Made {
        videos: &[
            ("Left", (3840, 2160)),
            ("Right", (3440, 1440)),
            ("Notes", (1920, 1080)),
            ("Camera", (1920, 1080)),
            ("Phone", (1080, 1920)),
        ],
        ..Made::default()
    };
    let test = Test::open(cx, &[("one", made)]);
    settle(cx, "the preview", |cx| {
        test.act(cx, |_, _| {});
        matches!(test.preview(cx, "one"), Some(Ok(_)))
    });
}

#[gpui_kit::test]
fn a_volume_is_not_lost_with_the_next_recording(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.wait(cx);
    test.click(cx, "mute");
    test.click_first_row(cx);
    // At once, before the change would be saved by itself.
    test.press(cx, &["down"]);
    test.wait(cx);
    assert_eq!(test.ask(cx, |player| player.folder_name()), "two");
    assert!(test.has_label(cx, "Unmute"));
}

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_a_recording(cx: &mut TestAppContext) {
    let test = Test::open(
        cx,
        &[("one", split()), ("two", split()), ("three", split())],
    );
    test.wait(cx);
    let all = [
        "Play",
        "Open folder",
        "Edit",
        "Save as\u{2026}",
        "Show in folder",
        "Delete recording\u{2026}",
    ];
    let second = test.row(cx, 1);
    test.right_click(cx, second);
    assert_eq!(test.menu(cx), all);
    assert_eq!(test.shown(cx), "two", "it is selected");
    test.press(cx, &["escape"]);
    assert!(test.menu(cx).is_empty());
    // The row has the keyboard again.
    test.press(cx, &["down"]);
    assert_eq!(test.shown(cx), "three");
    test.press(cx, &["up"]);

    // From the keyboard, and with it to the end.
    for key in ["shift-f10", "menu"] {
        test.press(cx, &[key]);
        assert_eq!(test.menu(cx), all, "{key}");
        test.press(cx, &["escape"]);
        assert!(test.menu(cx).is_empty(), "{key}");
    }
    test.wait(cx);
    test.press(cx, &["shift-f10", "down", "enter"]);
    assert!(test.menu(cx).is_empty(), "it closes after an action");
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["shift-f10"]);
    assert_eq!(test.menu(cx)[0], "Pause");
    // A click elsewhere closes it.
    let elsewhere = test.center(cx, "recording-player");
    test.act(cx, |window, cx| {
        window.pointer_move(elsewhere, None, cx);
        window.pointer_down(elsewhere, MouseButton::Left, cx);
        window.pointer_up(elsewhere, MouseButton::Left, cx);
    });
    assert!(test.menu(cx).is_empty());

    // The button has the same, but for what has buttons beside it.
    test.click(cx, "recording-menu");
    assert_eq!(test.menu(cx), all[3..]);
    test.press(cx, &["escape"]);

    // One that is not open yet plays as soon as it is.
    let third = test.row(cx, 2);
    test.right_click(cx, third);
    test.click_label(cx, "Play");
    assert_eq!(test.shown(cx), "three");
    test.wait(cx);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    settle(cx, "sound", |cx| {
        test.app.speaker.advance(Duration::from_millis(10));
        test.position(cx) > Duration::from_millis(100)
    });

    // Both keys and the menu ask before they delete.
    for by in ["delete", "backspace", "menu"] {
        let third = test.row(cx, 2);
        if by == "menu" {
            test.right_click(cx, third);
            test.click_label(cx, "Delete recording\u{2026}");
        } else {
            test.right_click(cx, third);
            test.press(cx, &["escape", by]);
        }
        assert!(test.has_label(cx, "Delete recording"), "{by}");
        test.press(cx, &["escape"]);
        assert!(!test.has_label(cx, "Delete recording"), "{by}");
    }
    assert!(test.path("three").exists());
}

#[gpui_kit::test]
fn the_menu_of_a_row_that_opens_below_itself(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    cx.simulate_window_resize(test.window, size(px(620.0), px(1100.0)));
    let second = test.row(cx, 1);
    test.right_click(cx, second);
    let is_open = |cx: &TestAppContext| {
        let player = |page: &MediaPage, _: &App| page.recording_player().is_some();
        test.page.read_with(cx, player)
    };
    assert!(!is_open(cx), "nothing moves from under the menu");
    test.click_label(cx, "Play");
    assert!(is_open(cx));
    assert_eq!(test.shown(cx), "two");
    test.wait(cx);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
}

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_a_video(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    let left = test.center(cx, "video-Left");
    test.right_click(cx, left);
    assert_eq!(test.menu(cx), ["Show only this video", "Hide", "Open file"]);
    assert_eq!(test.names(cx).len(), 3, "a right click alone does nothing");
    // The keys of the player go on working after it.
    test.press(cx, &["escape", "space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["space"]);

    test.right_click(cx, left);
    test.click_label(cx, "Show only this video");
    assert_eq!(test.names(cx), ["Left"]);
    test.press(cx, &["space"]);
    assert!(test.ask(cx, RecordingPlayer::is_playing));
    test.press(cx, &["space"]);
    // The one on the stage needs no pointer.
    for key in ["shift-f10", "menu"] {
        test.press(cx, &[key]);
        assert_eq!(
            test.menu(cx),
            ["Show all videos", "Hide", "Open file"],
            "{key}"
        );
        test.press(cx, &["escape"]);
    }
    test.press(cx, &["menu", "down", "enter"]);
    assert_eq!(test.names(cx).len(), 3);

    // In full screen, too.
    test.press(cx, &["f"]);
    let left = test.center(cx, "video-Left");
    test.right_click(cx, left);
    test.click_label(cx, "Hide");
    assert_eq!(test.names(cx), ["Wide", "Right"]);
    test.press(cx, &["escape"]);
    assert!(!test.has(cx, "full-screen"));

    // The rows below say the same.
    let row = |cx: &mut TestAppContext, name: &str| {
        let mut at = None;
        test.act(cx, |window, _| {
            let mut all = window.elements().into_iter();
            let is_it = |element: &ElementSnapshot| {
                element.role() == Some(Role::ListItem) && element.label() == Some(name)
            };
            at = all.find(is_it).map(|row| row.bounds().center());
        });
        at.unwrap()
    };
    let at = row(cx, "Left");
    test.right_click(cx, at);
    assert_eq!(test.menu(cx), ["Show", "Open file"]);
    test.click_label(cx, "Show");
    assert_eq!(test.names(cx).len(), 3);
    let at = row(cx, "Music");
    test.right_click(cx, at);
    assert_eq!(test.menu(cx), ["Mute", "Open file"]);
    test.click_label(cx, "Mute");
    assert!(test.has_label(cx, "Unmute Music"));
    test.right_click(cx, at);
    test.click_label(cx, "Open file");
    let opened = test.app.opened.list();
    assert!(
        Path::new(&opened[0]).ends_with("one/Music.flac"),
        "{opened:?}"
    );
}

#[gpui_kit::test]
fn the_menu_of_a_video_has_its_sound(cx: &mut TestAppContext) {
    let made = Made {
        program: Some((1920, 1080)),
        ..split()
    };
    let test = Test::open(cx, &[("one", made)]);
    test.wait(cx);
    let scene = test.center(cx, "video-program");
    test.right_click(cx, scene);
    // There is no other video to hide for this one.
    assert_eq!(test.menu(cx), ["Hide", "Mute its sound", "Open file"]);
    test.click_label(cx, "Mute its sound");
    assert!(test.has_label(cx, "Unmute Whole mix"));
    test.right_click(cx, scene);
    test.click_label(cx, "Unmute its sound");
    assert!(test.has_label(cx, "Mute Whole mix"));
}

#[gpui_kit::test]
fn the_menu_selects_a_video_that_is_arranged(cx: &mut TestAppContext) {
    let test = Test::open(cx, &[("one", split())]);
    test.wait(cx);
    test.pick_layout(cx, "Custom");
    let all = ["Make larger", "Make smaller", "Hide", "Open file"];
    let left = test.center(cx, "video-Left");
    test.right_click(cx, left);
    assert_eq!(test.menu(cx), all);
    assert!(test.has(cx, "place-handle+1+1"), "it is selected");
    let before = test.place(cx, "Left");
    test.click_label(cx, "Make larger");
    let larger = test.place(cx, "Left");
    assert!((larger.width - before.width - 10.0).abs() < 0.1);
    // By number, and then from the keyboard.
    test.press(cx, &["3", "menu"]);
    assert_eq!(test.menu(cx), all);
    test.press(cx, &["escape", "right"]);
    near(test.place(cx, "Left"), larger);
    test.press(cx, &["menu"]);
    test.click_label(cx, "Hide");
    assert_eq!(test.names(cx), ["Wide", "Left"]);
    assert!(!test.has(cx, "place-handle+1+1"));
}
