//! Changes how the videos and sounds of made-up recordings look and sound: with clicks, drags and keys on a window
//! that is laid out but not shown. What the effects do to pictures and samples is tested in `deck-recorder`.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/player.rs"]
mod support;

use deck_core::serde_json;
use deck_recorder::takes::{EDITS_FILE, Edit, EditsFile, TrackEdit};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, ElementId, MouseButton, TestAppContext, point, px, size};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::media::player::effects::Target;
use rizzy_deck::services::headless::settle;
use std::time::Duration;
use support::{Made, Test, split};

/// The rows of the list: the whole, then the videos Wide, Left and Right, then Microphone and Music.
const WHOLE: usize = 0;
const WIDE: usize = 1;
const LEFT: usize = 2;
const MICROPHONE: usize = 4;
const MUSIC: usize = 5;

trait Effects {
    fn choose_row(&self, cx: &mut TestAppContext, index: usize);
    fn edit_of(&self, cx: &TestAppContext) -> Edit;
    fn track(&self, cx: &TestAppContext, id: &str) -> TrackEdit;
    fn target(&self, cx: &TestAppContext) -> Option<Target>;
    fn slide(&self, cx: &mut TestAppContext, label: &str, by: &[f32]);
    fn type_number(&self, cx: &mut TestAppContext, label: &str, value: &str);
    fn is_saved(&self, cx: &mut TestAppContext) -> EditsFile;
}

impl Effects for Test {
    fn choose_row(&self, cx: &mut TestAppContext, index: usize) {
        self.act(cx, |window, cx| window.click(("effect", index), cx));
    }

    fn edit_of(&self, cx: &TestAppContext) -> Edit {
        self.ask(cx, |player| player.edit().clone())
    }

    fn track(&self, cx: &TestAppContext, id: &str) -> TrackEdit {
        self.edit_of(cx).track(id)
    }

    fn target(&self, cx: &TestAppContext) -> Option<Target> {
        self.ask(cx, |player| player.effect_target())
    }

    /// Holds a slider, moves it to these shares of its width, and lets it go.
    fn slide(&self, cx: &mut TestAppContext, label: &str, to: &[f32]) {
        let mut bounds = Bounds::default();
        self.act(cx, |window, _| {
            let all = window.elements().into_iter();
            let found = all.rev().find(|element| element.label() == Some(label));
            bounds = found.unwrap_or_else(|| panic!("no {label}")).bounds();
        });
        let at = |share: f32| {
            let x = bounds.left() + bounds.size.width * share;
            point(x, bounds.center().y)
        };
        // One after the other: what a slider says is heard when the event is over.
        let left = Some(MouseButton::Left);
        self.act(cx, |window, cx| window.pointer_move(at(to[0]), None, cx));
        self.act(cx, |window, cx| {
            window.pointer_down(at(to[0]), MouseButton::Left, cx);
        });
        for share in to {
            // The first move of a drag only begins it.
            for _ in 0..2 {
                self.act(cx, |window, cx| window.pointer_move(at(*share), left, cx));
            }
        }
        self.act(cx, |window, cx| {
            window.pointer_up(at(to[to.len() - 1]), MouseButton::Left, cx);
        });
    }

    fn type_number(&self, cx: &mut TestAppContext, label: &str, value: &str) {
        self.click_label(cx, label);
        self.press(cx, &[mod_key!("a")]);
        self.act(cx, |window, cx| window.input(value, cx));
    }

    /// Saves a version, and says what is written beside the recording then.
    fn is_saved(&self, cx: &mut TestAppContext) -> EditsFile {
        self.press(cx, &[mod_key!("s")]);
        let read = || {
            let text = std::fs::read_to_string(self.path("one").join(EDITS_FILE)).ok()?;
            serde_json::from_str::<EditsFile>(&text).ok()
        };
        settle(cx, "the save", |cx| {
            self.act(cx, |_, _| {});
            let is_there = read().is_some_and(|edits| !edits.versions.is_empty());
            !self.app.services.exports.is_busy() && is_there
        });
        read().unwrap()
    }
}

/// The effects of a recording, in a window that has room for all of them.
fn open(cx: &mut TestAppContext) -> Test {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    cx.simulate_window_resize(test.window, size(px(1720.0), px(1200.0)));
    test.wait(cx);
    test.give_keys(cx);
    test.press(cx, &["e"]);
    test.wait(cx);
    test.click_label(cx, "Effects");
    test
}

#[gpui_kit::test]
fn a_look_is_set_with_sliders_and_each_drag_is_one_step(cx: &mut TestAppContext) {
    let test = open(cx);
    // The video that is seen best is the one to begin with.
    assert_eq!(test.target(cx), Some(Target::Video(0)));
    test.slide(cx, "Brightness", &[0.5, 0.6, 0.75]);
    let look = test.track(cx, "Wide").look;
    assert!((look.brightness - 0.5).abs() < 0.1, "{look:?}");
    assert_eq!((look.contrast, look.blur), (0.0, 0.0));
    let words = format!("+{:.0}", look.brightness * 100.0);
    assert_eq!(test.label(cx, "value-brightness"), words);
    test.slide(cx, "Blur", &[0.1, 0.3]);
    assert!(test.track(cx, "Wide").look.blur > 0.2);
    // The other videos stay as they are.
    assert!(test.track(cx, "Left").look.is_none());

    test.give_keys(cx);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.track(cx, "Wide").look, look);
    test.press(cx, &[mod_key!("z")]);
    assert!(test.edit_of(cx).is_empty());
    assert_eq!(test.label(cx, "value-brightness"), "0");
    test.press(cx, &[mod_key!("shift-z"), mod_key!("shift-z")]);
    assert!(test.track(cx, "Wide").look.blur > 0.2);

    // One is taken back, then all of this video.
    test.click(cx, "reset-brightness");
    let left = test.track(cx, "Wide").look;
    assert!(left.brightness == 0.0 && left.blur > 0.2);
    assert!(!test.has(cx, "reset-brightness"));
    test.click(cx, "reset-effects");
    assert!(test.edit_of(cx).is_empty());
    test.give_keys(cx);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.track(cx, "Wide").look, left);
}

#[gpui_kit::test]
fn a_slider_with_the_keyboard_goes_by_steps(cx: &mut TestAppContext) {
    let test = open(cx);
    // Not on the knob, which does not take the keyboard.
    test.slide(cx, "Contrast", &[0.7]);
    let before = test.track(cx, "Wide").look.contrast;
    test.press(cx, &["right", "right"]);
    let after = test.track(cx, "Wide").look.contrast;
    assert!((after - before - 0.02).abs() < 1e-3, "{before} {after}");
    assert_eq!(
        test.position(cx),
        Duration::ZERO,
        "the player stays where it is"
    );
}

#[gpui_kit::test]
fn a_cropped_video_is_laid_out_by_what_is_left(cx: &mut TestAppContext) {
    let test = open(cx);
    let shape = |test: &Test, cx: &mut TestAppContext| {
        let place = test.place(cx, "Wide");
        place.width / place.height
    };
    let before = shape(&test, cx);
    test.type_number(cx, "Percent cut off at the left", "25");
    test.type_number(cx, "Percent cut off at the right", "25");
    let crop = test.track(cx, "Wide").crop;
    assert_eq!((crop.left, crop.right, crop.top), (0.25, 0.25, 0.0));
    let after = shape(&test, cx);
    assert!((after / before - 0.5).abs() < 0.02, "{before} {after}");
    // Something is always left.
    test.type_number(cx, "Percent cut off at the right", "90");
    assert!((test.track(cx, "Wide").crop.right - 0.7).abs() < 1e-4);
    // Letters and numbers there are no keys of the player, and Escape goes back to it.
    assert!(test.ask(cx, |player| player.alone().is_none()));
    test.press(cx, &["escape", mod_key!("z"), mod_key!("z")]);
    assert!(test.edit_of(cx).is_empty() && test.ask(cx, |player| player.is_editing()));
    assert!((shape(&test, cx) - before).abs() < 0.01);
}

#[gpui_kit::test]
fn sounds_have_their_own(cx: &mut TestAppContext) {
    let test = open(cx);
    test.choose_row(cx, MICROPHONE);
    assert_eq!(test.target(cx), Some(Target::Sound(0)));
    test.click(cx, "reducenoise");
    test.click(cx, "evenvolume");
    let sound = test.track(cx, "Microphone").sound;
    assert!(sound.reduce_noise && sound.even_volume && sound.volume_db == 0.0);
    test.slide(cx, "Volume", &[0.9, 0.5]);
    let volume = test.track(cx, "Microphone").sound.volume_db;
    assert!((volume + 24.0).abs() < 3.0, "{volume}");

    // The slider in the list of tracks is the same one now, and that for watching is left alone.
    test.click_label(cx, "Tracks");
    test.slide(cx, "Volume of Microphone", &[0.5, 0.2]);
    let volume = test.track(cx, "Microphone").sound.volume_db;
    assert!(volume < -36.0, "{volume}");
    assert_eq!(
        test.ask(cx, |player| player.view().track("Microphone").volume_db),
        0.0
    );
    test.give_keys(cx);
    test.press(
        cx,
        &[mod_key!("z"), mod_key!("z"), mod_key!("z"), mod_key!("z")],
    );
    assert!(test.edit_of(cx).is_empty());
    // While it is watched it is the other way round.
    test.press(cx, &["e"]);
    test.wait(cx);
    test.slide(cx, "Volume of Microphone", &[0.5, 0.2]);
    assert!(test.edit_of(cx).is_empty());
    assert!(!test.ask(cx, |player| player.is_editing()));
    let volume = test.ask(cx, |player| player.view().track("Microphone").volume_db);
    assert!(volume < -36.0, "{volume}");
}

#[gpui_kit::test]
fn fades_are_for_everything(cx: &mut TestAppContext) {
    let test = open(cx);
    test.choose_row(cx, WHOLE);
    test.slide(cx, "Fade in", &[0.0, 0.2]);
    test.slide(cx, "Fade out", &[0.0, 0.1]);
    let edit = test.edit_of(cx);
    assert!(edit.fade_in_ms.abs_diff(2000) < 500 && edit.fade_out_ms.abs_diff(1000) < 500);
    assert!(edit.fade_in_ms.is_multiple_of(100), "{}", edit.fade_in_ms);
    assert_eq!(test.label(cx, "value-fadeout"), {
        format!("{:.1} s", f64::from(edit.fade_out_ms) / 1000.0)
    });
    // All at once, whatever is chosen.
    test.choose_row(cx, LEFT);
    test.slide(cx, "Saturation", &[0.5, 0.0]);
    assert_eq!(test.track(cx, "Left").look.saturation, -1.0);
    test.click(cx, "reset-all-effects");
    assert!(test.edit_of(cx).is_empty());
}

#[gpui_kit::test]
fn what_is_left_out_is_not_saved(cx: &mut TestAppContext) {
    let test = open(cx);
    test.choose_row(cx, LEFT);
    test.click(cx, "include");
    test.choose_row(cx, MUSIC);
    test.click(cx, "include");
    assert!(test.track(cx, "Left").is_left_out && test.track(cx, "Music").is_left_out);
    // It is still there to be looked at, and says what becomes of it.
    assert_eq!(test.names(cx).len(), 3);
    // Taking the effects back is something else.
    test.choose_row(cx, WIDE);
    test.slide(cx, "Contrast", &[0.5, 0.6]);
    test.click(cx, "reset-all-effects");
    assert!(test.track(cx, "Left").is_left_out);
    test.give_keys(cx);
    let edits = test.is_saved(cx);
    // Every file of the version, wherever it is in its folder.
    let mut files = Vec::new();
    let mut folders = vec![test.path("one").join(&edits.versions[0].folder)];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => folders.push(path),
                false => files.push(path.display().to_string()),
            }
        }
    }
    let has = |name: &str| files.iter().any(|file| file.contains(name));
    for kept in ["Wide", "Right", "Microphone"] {
        assert!(has(kept), "{kept} is not in {files:?}");
    }
    assert!(!has("Left") && !has("Music"), "{files:?}");
    let edit = edits.versions[0].edit.as_ref().unwrap();
    assert!(edit.track("Left").is_left_out);

    // With nothing left there is nothing to save.
    for row in [WIDE, 3, MICROPHONE] {
        test.choose_row(cx, row);
        test.click(cx, "include");
    }
    test.give_keys(cx);
    test.press(cx, &[mod_key!("s")]);
    assert!(!test.app.services.exports.is_busy());
}

#[gpui_kit::test]
fn every_effect_goes_to_its_own_file(cx: &mut TestAppContext) {
    let test = open(cx);
    test.choose_row(cx, LEFT);
    test.slide(cx, "Blur", &[0.0, 0.5]);
    test.choose_row(cx, MUSIC);
    test.click(cx, "evenvolume");
    test.give_keys(cx);
    test.is_saved(cx);
    let asked = test.app.writer.asked();
    let mut changed: Vec<_> = (asked.iter())
        .filter(|(ask, _)| {
            ask.is_drawn_on() || ask.sounds.iter().any(|sound| ask.is_changed(sound))
        })
        .filter_map(|(ask, _)| ask.file.file_name()?.to_str())
        .collect();
    changed.sort_unstable();
    assert_eq!(changed, ["Left.mkv", "Music.flac"]);
}

#[gpui_kit::test]
fn the_list_has_keys_and_menus(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.choose_row(cx, WIDE);
    test.press(cx, &["down"]);
    assert_eq!(test.target(cx), Some(Target::Video(1)));
    test.press(cx, &["up", "up", "up"]);
    assert_eq!(test.target(cx), Some(Target::Whole));

    let of_sound = ["Mute", "Leave out when saving", "Open file"];
    menus.check(cx, ("effect", MICROPHONE), &of_sound);
    assert_eq!(test.target(cx), Some(Target::Sound(0)));
    test.click(cx, "reducenoise");
    let changed = [
        "Mute",
        "Reset effects",
        "Leave out when saving",
        "Open file",
    ];
    menus.check(cx, ("effect", MICROPHONE), &changed);
    test.choose_row(cx, MICROPHONE);
    menus.check_keys(cx, &changed);
    menus.take(cx, ("effect", MICROPHONE), "Leave out when saving");
    assert!(test.track(cx, "Microphone").is_left_out);
    menus.take(cx, ("effect", MICROPHONE), "Include when saving");
    menus.take(cx, ("effect", MICROPHONE), "Reset effects");
    assert!(test.edit_of(cx).is_empty());
    // It has nothing to offer while nothing is changed.
    test.choose_row(cx, WHOLE);
    test.slide(cx, "Fade in", &[0.0, 0.2]);
    let whole = ["Reset the fades", "Reset all effects"];
    menus.check(cx, ("effect", WHOLE), &whole);

    // From the list of tracks to the effects on one of them.
    test.click_label(cx, "Tracks");
    menus.take(cx, ("track", 4_usize), "Change effects");
    assert_eq!(test.target(cx), Some(Target::Sound(1)));
    assert!(test.has(cx, "effect-fields"));
}

#[gpui_kit::test]
fn the_effects_are_those_of_the_video_that_is_looked_at(cx: &mut TestAppContext) {
    let test = open(cx);
    test.press(cx, &["2"]);
    assert_eq!(
        test.ask(cx, |player| player.alone().map(str::to_owned))
            .as_deref(),
        Some("Left")
    );
    assert_eq!(test.target(cx), Some(Target::Video(1)));
    let row: ElementId = ("effect", LEFT).into();
    test.act(cx, |window, _| {
        assert_eq!(window.find(row).selected(), Some(true));
    });
}

#[gpui_kit::test]
fn a_recording_of_sounds_has_them_too(cx: &mut TestAppContext) {
    let sounds = Made {
        sounds: &["Microphone", "Music"],
        ..Made::default()
    };
    let test = Test::open(cx, &[("one", sounds)]);
    cx.simulate_window_resize(test.window, size(px(1720.0), px(1200.0)));
    settle(cx, "the player", |cx| {
        test.act(cx, |_, _| {});
        test.has(cx, "transport") && test.ask(cx, |player| player.why_not_edit().is_none())
    });
    test.give_keys(cx);
    test.press(cx, &["e"]);
    settle(cx, "the editor", |cx| test.has(cx, "edit-tab"));
    assert!(
        !test.has_label(cx, "Text"),
        "there is no video to put one on"
    );
    test.click_label(cx, "Effects");
    assert_eq!(test.target(cx), Some(Target::Sound(0)));
    test.click(cx, "evenvolume");
    assert!(test.track(cx, "Microphone").sound.even_volume);
}

#[gpui_kit::test]
fn the_keys_bring_a_row_into_view_with_its_controls_beside_it(cx: &mut TestAppContext) {
    let test = open(cx);
    cx.simulate_window_resize(test.window, size(px(1080.0), px(720.0)));
    test.choose_row(cx, WHOLE);
    let is_seen = |test: &Test, cx: &mut TestAppContext, row: usize| {
        let mut is_seen = false;
        test.act(cx, |window, _| {
            is_seen = window.find(ElementId::from(("effect", row))).visible();
        });
        is_seen
    };
    assert!(!is_seen(&test, cx, MUSIC));
    test.press(cx, &["down", "down", "down", "down", "down"]);
    assert_eq!(test.target(cx), Some(Target::Sound(1)));
    assert!(is_seen(&test, cx, MUSIC) && !is_seen(&test, cx, WHOLE));
    // The controls have not moved away.
    test.click(cx, "reducenoise");
    assert!(test.track(cx, "Music").sound.reduce_noise);
}

#[gpui_kit::test]
fn quick_drags_are_steps_of_their_own_and_quick_keys_are_one(cx: &mut TestAppContext) {
    let test = open(cx);
    let brightness = |cx: &TestAppContext| test.track(cx, "Wide").look.brightness;
    test.slide(cx, "Brightness", &[0.5, 0.75]);
    let first = brightness(cx);
    test.slide(cx, "Brightness", &[0.75, 0.9]);
    assert!(brightness(cx) > first);
    test.click(cx, "undo");
    assert_eq!(brightness(cx), first);
    test.click(cx, "undo");
    assert_eq!(brightness(cx), 0.0);

    // Two clicks beside the knob, and then the keys, which are a third step together.
    test.slide(cx, "Contrast", &[0.7]);
    let contrast = |cx: &TestAppContext| test.track(cx, "Wide").look.contrast;
    let first = contrast(cx);
    test.slide(cx, "Contrast", &[0.3]);
    let second = contrast(cx);
    test.press(cx, &["right", "right", "right"]);
    assert!((contrast(cx) - second - 0.03).abs() < 1e-3);
    for wanted in [second, first, 0.0] {
        test.click(cx, "undo");
        assert_eq!(contrast(cx), wanted);
    }
}

/// A text that was selected before is not what the keys are about there.
#[gpui_kit::test]
fn the_keys_in_the_list_leave_texts_alone(cx: &mut TestAppContext) {
    let test = open(cx);
    test.give_keys(cx);
    test.press(cx, &["t"]);
    test.act(cx, |window, cx| window.input("Hello", cx));
    test.press(cx, &["escape"]);
    let selected =
        |test: &Test, cx: &TestAppContext| test.ask(cx, |player| player.selected_text().is_some());
    let texts = test.edit_of(cx).texts;
    assert!(selected(&test, cx));
    test.click_label(cx, "Effects");
    // Tab goes there without choosing anything.
    let keys = ["delete", "backspace", "enter", mod_key!("d"), "alt-up"];
    for _ in 0..40 {
        test.press(cx, &["tab"]);
        let mut is_there = false;
        test.act(cx, |window, _| {
            is_there = window.find("effects").focused() == Some(true);
        });
        if is_there {
            test.press(cx, &keys);
            assert_eq!(test.edit_of(cx).texts, texts);
            assert!(test.has(cx, "effect-fields"), "it is still the same tab");
        }
    }
    test.choose_row(cx, MICROPHONE);
    assert!(!selected(&test, cx));
    test.press(cx, &keys);
    assert_eq!(test.edit_of(cx).texts, texts);
    // The effects follow undo while a number is typed.
    test.choose_row(cx, WIDE);
    test.type_number(cx, "Percent cut off at the left", "25");
    test.click(cx, "undo");
    assert_eq!(test.track(cx, "Wide").crop.left, 0.0);
    test.press(cx, &["end"]);
    test.act(cx, |window, cx| window.input("5", cx));
    assert!((test.track(cx, "Wide").crop.left - 0.05).abs() < 1e-4);
}
