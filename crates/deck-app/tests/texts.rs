//! Puts texts on made-up recordings: with keys, clicks and drags on a window that is laid out but not shown. The
//! pictures are made up, and the texts are drawn on them as on real ones.

#[path = "support/menu.rs"]
mod menu;
#[path = "support/player.rs"]
mod support;

use deck_core::serde_json;
use deck_recorder::TextAlign;
use deck_recorder::takes::{EDITS_FILE, Edit, EditsFile, TextLayer};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Bounds, ElementId, Modifiers, MouseButton, Pixels, Point, TestAppContext, point, px, size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::services::headless::settle;
use std::time::Duration;
use support::{Test, split, write};

const TOP_OF_ONE: &[&str] = &[
    "Edit text",
    "Duplicate",
    "Start here",
    "End here",
    "Move to Left",
    "Move to Right",
    "Delete",
];

trait Texts {
    fn click_on(&self, cx: &mut TestAppContext, id: impl Into<ElementId>);
    fn place_of(&self, cx: &mut TestAppContext, id: impl Into<ElementId>)
    -> Option<Bounds<Pixels>>;
    fn edit(&self, cx: &mut TestAppContext);
    fn texts(&self, cx: &TestAppContext) -> Vec<TextLayer>;
    fn words(&self, cx: &TestAppContext) -> Vec<String>;
    fn chosen(&self, cx: &TestAppContext) -> Option<String>;
    fn type_in(&self, cx: &mut TestAppContext, words: &str);
    fn add(&self, cx: &mut TestAppContext, words: &str);
    fn boxed(&self, cx: &mut TestAppContext, at: usize) -> Bounds<Pixels>;
    fn pull(
        &self,
        cx: &mut TestAppContext,
        from: Point<Pixels>,
        by: (f32, f32),
        keys: Modifiers,
        is_let_go: bool,
    );
    fn click_at(&self, cx: &mut TestAppContext, at: Point<Pixels>);
    fn set_number(&self, cx: &mut TestAppContext, label: &str, value: &str);
    fn edits(&self, name: &str) -> EditsFile;
}

impl Texts for Test {
    fn click_on(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn place_of(
        &self,
        cx: &mut TestAppContext,
        id: impl Into<ElementId>,
    ) -> Option<Bounds<Pixels>> {
        let mut found = None;
        self.act(cx, |window, _| {
            found = window.try_find(id).map(|own| own.bounds())
        });
        found
    }

    fn edit(&self, cx: &mut TestAppContext) {
        self.wait(cx);
        self.give_keys(cx);
        self.press(cx, &["e"]);
        self.wait(cx);
        assert!(self.has(cx, "edit-bar"));
    }

    fn texts(&self, cx: &TestAppContext) -> Vec<TextLayer> {
        self.ask(cx, |player| player.edit().texts.clone())
    }

    /// From the bottom one up.
    fn words(&self, cx: &TestAppContext) -> Vec<String> {
        self.texts(cx).into_iter().map(|text| text.text).collect()
    }

    fn chosen(&self, cx: &TestAppContext) -> Option<String> {
        self.ask(cx, |player| player.selected_text().map(|t| t.text.clone()))
    }

    /// Types where the keyboard is.
    fn type_in(&self, cx: &mut TestAppContext, words: &str) {
        self.act(cx, |window, cx| window.input(words, cx));
    }

    fn add(&self, cx: &mut TestAppContext, words: &str) {
        self.give_keys(cx);
        self.press(cx, &["t"]);
        self.type_in(cx, words);
        self.press(cx, &["escape"]);
        assert_eq!(self.chosen(cx).as_deref(), Some(words));
    }

    /// Where a text is in the window, once it is drawn as it is now.
    fn boxed(&self, cx: &mut TestAppContext, at: usize) -> Bounds<Pixels> {
        let (mut last, mut same) = (None, 0);
        let mut found = Bounds::default();
        settle(cx, "the box of a text", |cx| {
            std::thread::sleep(Duration::from_millis(20));
            self.act(cx, |_, _| {});
            let now = self.place_of(cx, ("text-box", at));
            found = now.unwrap_or_default();
            // On a computer with much to do, the picture that it was drawn on last may take a while.
            same = match now.is_some() && now == last {
                true => same + 1,
                false => 0,
            };
            last = now;
            same == 5
        });
        found
    }

    fn pull(
        &self,
        cx: &mut TestAppContext,
        from: Point<Pixels>,
        by: (f32, f32),
        keys: Modifiers,
        is_let_go: bool,
    ) {
        self.act(cx, |window, cx| {
            window.change_modifiers(keys, cx);
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
        });
        self.act(cx, |window, cx| {
            for part in [0.4, 0.8, 1.0] {
                let at = from + point(px(by.0 * part), px(by.1 * part));
                window.pointer_move(at, Some(MouseButton::Left), cx);
            }
            if is_let_go {
                let at = from + point(px(by.0), px(by.1));
                window.pointer_up(at, MouseButton::Left, cx);
            }
            window.change_modifiers(Modifiers::default(), cx);
        });
    }

    fn click_at(&self, cx: &mut TestAppContext, at: Point<Pixels>) {
        self.act(cx, |window, cx| {
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            window.pointer_up(at, MouseButton::Left, cx);
        });
    }

    /// Types a number into the field with this name.
    fn set_number(&self, cx: &mut TestAppContext, label: &str, value: &str) {
        self.click_label(cx, label);
        self.press(cx, &[mod_key!("a")]);
        self.type_in(cx, value);
    }

    fn edits(&self, name: &str) -> EditsFile {
        let text = std::fs::read_to_string(self.path(name).join(EDITS_FILE)).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn open(cx: &mut TestAppContext) -> Test {
    let test = Test::open(cx, &[("one", split()), ("two", split())]);
    test.edit(cx);
    test
}

fn is_near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

#[gpui_kit::test]
fn a_text_is_added_typed_and_undone(cx: &mut TestAppContext) {
    let test = open(cx);
    test.press(cx, &["shift-right", "shift-right", "t"]);
    let [text] = &test.texts(cx)[..] else {
        panic!("one text");
    };
    // At the bottom of the largest video, from the picture that is shown, for five seconds.
    assert_eq!((text.tile.as_str(), text.x), ("Wide", 0.5));
    assert!(text.y > 0.8 && text.background.is_some() && text.align == TextAlign::Center);
    assert_eq!((text.start_ms, text.end_ms), (2000, 7000));
    // What is typed replaces the words it begins with. No letter is a key of the player.
    test.type_in(cx, "to x it");
    assert_eq!(test.words(cx), ["to x it"]);
    assert_eq!(test.position(cx), Duration::from_secs(2));
    assert_eq!(test.ask(cx, |player| player.edit().start_ms), 0);
    test.press(cx, &["enter"]);
    test.type_in(cx, "more");
    assert_eq!(test.words(cx), ["to x it\nmore"]);
    assert!(!test.ask(cx, RecordingPlayer::is_playing));

    // Escape goes back to the player, then leaves the text, and only then the editor.
    test.press(cx, &["escape"]);
    assert!(test.chosen(cx).is_some());
    test.press(cx, &["escape"]);
    assert!(test.chosen(cx).is_none() && test.ask(cx, RecordingPlayer::is_editing));

    // What was typed at once is one step.
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.words(cx), ["Text"]);
    test.press(cx, &[mod_key!("z")]);
    assert!(test.texts(cx).is_empty());
    test.press(cx, &[mod_key!("shift-z"), mod_key!("shift-z")]);
    assert_eq!(test.words(cx), ["to x it\nmore"]);

    test.save(cx);
    let draft = test.edits("one").draft;
    assert_eq!(draft.texts, test.texts(cx));
}

#[gpui_kit::test]
fn near_the_end_a_text_ends_with_the_recording(cx: &mut TestAppContext) {
    let test = open(cx);
    test.press(cx, &["end", "shift-left", "shift-left", "t"]);
    let text = test.texts(cx).remove(0);
    assert_eq!((text.start_ms, text.end_ms), (8000, 10_000));
}

#[gpui_kit::test]
fn a_text_is_moved_on_its_video(cx: &mut TestAppContext) {
    let test = open(cx);
    // So long that only its middle is near a line, in any font.
    test.add(cx, "Hello, all of you out there");
    let before = test.boxed(cx, 0);
    let place = test.place(cx, "Wide");
    let start = test.texts(cx).remove(0);
    test.pull(cx, before.center(), (40.0, -60.0), Modifiers::alt(), true);
    let moved = test.texts(cx).remove(0);
    let to = |by: f32, all: f32| by / all;
    let (x, y) = (
        start.x + to(40.0, place.width),
        start.y - to(60.0, place.height),
    );
    assert!(is_near(moved.x, x) && is_near(moved.y, y), "{moved:?}");
    let after = test.boxed(cx, 0);
    assert!((after.center().x - before.center().x - px(40.0)).abs() < px(2.0));
    assert!((after.center().y - before.center().y + px(60.0)).abs() < px(2.0));

    // Back near the middle it snaps, as in the scene editor.
    test.pull(cx, after.center(), (-37.0, 0.0), Modifiers::default(), true);
    assert_eq!(test.texts(cx)[0].x, 0.5);

    // Each drag is one step.
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx)[0], moved);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx)[0], start);

    // One that Escape gives up is none.
    let from = test.boxed(cx, 0).center();
    test.pull(cx, from, (50.0, -50.0), Modifiers::alt(), false);
    assert_ne!(test.texts(cx)[0], start);
    test.press(cx, &["escape"]);
    assert_eq!(test.texts(cx)[0], start);
    test.act(cx, |window, cx| {
        window.pointer_up(from, MouseButton::Left, cx);
    });
    assert_eq!(test.chosen(cx).as_deref(), Some("Hello"));
    let moved = start;

    // By single pixels of the video, and farther with Shift.
    let keys = ["right", "right", "up", "shift-left", "shift-down"];
    test.press(cx, &keys);
    let now = test.texts(cx).remove(0);
    let (right, down) = (-8.0 / 3440.0, 9.0 / 1440.0);
    assert!((now.x - moved.x - right).abs() < 1e-5, "{}", now.x);
    assert!((now.y - moved.y - down).abs() < 1e-5, "{}", now.y);
    // The time stands still, and it is one step.
    assert_eq!(test.position(cx), Duration::ZERO);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx)[0], moved);
}

#[gpui_kit::test]
fn corners_change_the_letters_and_sides_the_lines(cx: &mut TestAppContext) {
    let test = open(cx);
    test.add(cx, "Hello there");
    let before = test.boxed(cx, 0);
    let start = test.texts(cx).remove(0);
    let corner = test.center(cx, "text-handle-top-left");
    let by = (-before.size.width / px(1.0), -before.size.height / px(1.0));
    test.pull(cx, corner, by, Modifiers::alt(), true);
    let larger = test.texts(cx).remove(0);
    assert!(
        (larger.height / start.height - 2.0).abs() < 0.1,
        "{larger:?}"
    );
    let after = test.boxed(cx, 0);
    // The other corner stays.
    assert!(
        (after.right() - before.right()).abs() < px(3.0),
        "{after:?}"
    );
    assert!((after.bottom() - before.bottom()).abs() < px(3.0));

    // Too narrow for one line.
    let side = test.center(cx, "text-handle-right");
    let by = -after.size.width / px(1.0) * 0.4;
    test.pull(cx, side, (by, 0.0), Modifiers::alt(), true);
    let narrow = test.texts(cx).remove(0);
    assert!(narrow.wrap > 0.0 && narrow.height == larger.height);
    let wrapped = test.boxed(cx, 0);
    assert!(wrapped.size.height > after.size.height * 1.5, "{wrapped:?}");
    test.press(cx, &[mod_key!("z"), mod_key!("z")]);
    assert_eq!(test.texts(cx)[0], start);
}

#[gpui_kit::test]
fn the_fields_change_the_text(cx: &mut TestAppContext) {
    let test = open(cx);
    // High enough for all of them.
    cx.simulate_window_resize(test.window, size(px(1720.0), px(1200.0)));
    test.add(cx, "Hello");
    let text = |cx: &TestAppContext| test.texts(cx).remove(0);
    test.click(cx, "text-bold");
    test.click(cx, "text-italic");
    assert!(text(cx).bold && text(cx).italic);
    test.click_label(cx, "Right");
    assert_eq!(text(cx).align, TextAlign::Right);
    test.click(cx, "text-background");
    assert!(text(cx).background.is_none());
    test.click(cx, "text-background");
    assert!(text(cx).background.is_some());
    test.click(cx, "text-wrap");
    assert_eq!(text(cx).wrap, 0.8);
    test.set_number(cx, "Width of the lines in percent", "35");
    assert!(is_near(text(cx).wrap, 0.35));
    test.set_number(cx, "Size of the letters in pixels", "144");
    assert!(is_near(text(cx).height, 0.1));

    // A text that would be over by then moves, and it never ends before it begins.
    test.set_number(cx, "From, in seconds", "3.5");
    assert_eq!((text(cx).start_ms, text(cx).end_ms), (3500, 5000));
    test.set_number(cx, "From, in seconds", "7");
    assert_eq!((text(cx).start_ms, text(cx).end_ms), (7000, 8500));
    test.set_number(cx, "To, in seconds", "2");
    assert_eq!((text(cx).start_ms, text(cx).end_ms), (7000, 8500));
    test.set_number(cx, "To, in seconds", "9.25");
    assert_eq!(text(cx).end_ms, 9250);

    test.click(cx, "text-video");
    test.click_label(cx, "Left");
    assert_eq!(text(cx).tile, "Left");
}

#[gpui_kit::test]
fn times_are_set_with_keys_and_the_bar(cx: &mut TestAppContext) {
    let test = open(cx);
    test.add(cx, "Hello");
    let times = |cx: &TestAppContext| {
        let text = test.texts(cx).remove(0);
        (text.start_ms, text.end_ms)
    };
    test.at(cx, 0);
    // With a text the arrows move it, so the time is set by dragging it.
    let line = test.bounds(cx, "timeline");
    let inset = px(8.0);
    let at = |share: f32| {
        let width = line.size.width - inset * 2.0;
        point(line.left() + inset + width * share, line.top() + px(6.0))
    };
    test.click_at(cx, at(0.2));
    test.press(cx, &["shift-i"]);
    let (start, end) = times(cx);
    assert!(start.abs_diff(2000) < 40 && end == 5000, "{start}");
    test.click_at(cx, at(0.4));
    test.press(cx, &["shift-o"]);
    let (_, end) = times(cx);
    assert!(end.abs_diff(4017) < 40, "{end}");

    let bar = test.place_of(cx, ("timeline-bar", 0_usize)).unwrap();
    let second = (line.size.width - inset * 2.0) / px(1.0) / 10.0;
    test.pull(
        cx,
        bar.center(),
        (second * 3.0, 0.0),
        Modifiers::alt(),
        true,
    );
    let moved = times(cx);
    assert!(moved.0.abs_diff(start + 3000) < 40, "{moved:?}");
    assert!((moved.1 - moved.0).abs_diff(end - start) < 20, "{moved:?}");
    let edge = test.place_of(cx, ("bar-end", 0_usize)).unwrap().center();
    test.pull(cx, edge, (second * 2.0, 0.0), Modifiers::alt(), true);
    assert!(times(cx).1.abs_diff(moved.1 + 2000) < 40);
    // Each drag is one step.
    test.give_keys(cx);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(times(cx), moved);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(times(cx), (start, end));

    // Trimming leaves it alone.
    test.press(cx, &["escape", "home", "i"]);
    test.click_at(cx, at(0.3));
    test.press(cx, &["i"]);
    assert!(test.ask(cx, |player| player.edit().start_ms) > 2900);
    assert_eq!(times(cx), (start, end));
}

#[gpui_kit::test]
fn a_text_is_only_seen_in_its_time(cx: &mut TestAppContext) {
    let test = open(cx);
    test.press(cx, &["shift-right", "shift-right"]);
    test.add(cx, "Hello");
    test.boxed(cx, 0);
    test.press(cx, &["escape", "home"]);
    settle(cx, "a picture without it", |cx| {
        test.place_of(cx, ("text-box", 0_usize)).is_none()
    });
    // Choosing it in the list goes where it is seen.
    test.click_on(cx, ("text", 0_usize));
    test.at(cx, 2000);
    test.boxed(cx, 0);
}

#[gpui_kit::test]
fn the_list_orders_copies_and_deletes(cx: &mut TestAppContext) {
    let test = open(cx);
    for words in ["one", "two", "three"] {
        test.add(cx, words);
    }
    assert_eq!(test.words(cx), ["one", "two", "three"]);
    test.click_on(cx, ("text", 1_usize));
    assert_eq!(test.chosen(cx).as_deref(), Some("two"));
    // The list has the keyboard now: the top one comes first.
    test.press(cx, &["up"]);
    assert_eq!(test.chosen(cx).as_deref(), Some("three"));
    test.press(cx, &["down", "down"]);
    assert_eq!(test.chosen(cx).as_deref(), Some("one"));
    test.press(cx, &["alt-up"]);
    assert_eq!(test.words(cx), ["two", "one", "three"]);
    test.press(cx, &["alt-down", "alt-down"]);
    assert_eq!(test.words(cx), ["one", "two", "three"]);
    test.press(cx, &[mod_key!("d")]);
    assert_eq!(test.words(cx), ["one", "one", "two", "three"]);
    let texts = test.texts(cx);
    assert_ne!(texts[0].id, texts[1].id);
    assert_eq!(
        test.ask(cx, |p| p.selected_text().cloned()),
        Some(texts[1].clone())
    );
    test.press(cx, &["delete"]);
    assert_eq!(test.words(cx), ["one", "two", "three"]);
    test.click_on(cx, ("delete-text", 2_usize));
    assert_eq!(test.words(cx), ["one", "two"]);
    // It stays usable with keys after that.
    test.press(cx, &[mod_key!("z"), mod_key!("z")]);
    assert_eq!(test.words(cx), ["one", "one", "two", "three"]);
}

#[gpui_kit::test]
fn a_text_has_one_menu_everywhere(cx: &mut TestAppContext) {
    let test = open(cx);
    let menus = Menus(test.window);
    test.add(cx, "one");
    test.boxed(cx, 0);
    menus.check(cx, ("text", 0_usize), TOP_OF_ONE);
    menus.check(cx, ("text-box", 0_usize), TOP_OF_ONE);
    menus.check(cx, ("timeline-bar", 0_usize), TOP_OF_ONE);
    test.click_on(cx, ("text", 0_usize));
    menus.check_keys(cx, TOP_OF_ONE);

    menus.take(cx, ("text", 0_usize), "Duplicate");
    assert_eq!(test.words(cx), ["one", "one"]);
    menus.right_click(cx, ("text", 0_usize));
    let items = menus.items(cx);
    assert!(items.contains(&"Bring forward".into()) && !items.contains(&"Send backward".into()));
    menus.choose(cx, "Move to Left");
    let tiles = |cx: &TestAppContext| {
        let texts = test.texts(cx).into_iter();
        texts.map(|text| text.tile).collect::<Vec<_>>()
    };
    assert_eq!(tiles(cx), ["Left", "Wide"]);
    menus.take(cx, ("timeline-bar", 1_usize), "Delete");
    assert_eq!(tiles(cx), ["Left"]);
    // From the menu to the field with its words.
    menus.take(cx, ("text", 0_usize), "Edit text");
    test.type_in(cx, "other");
    assert_eq!(test.words(cx), ["other"]);
}

#[gpui_kit::test]
fn a_font_that_is_not_there_is_named(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let place = folder.path().join("recordings").join("one");
    write(&place, 1_000_000, &split());
    let mut text = TextLayer::new("Wide", Duration::ZERO, Duration::from_secs(10));
    text.font = "No Such Font".into();
    let draft = Edit {
        texts: vec![text],
        ..Edit::default()
    };
    let edits = EditsFile {
        draft,
        ..EditsFile::default()
    };
    let edits = serde_json::to_string(&edits).unwrap();
    std::fs::write(place.join(EDITS_FILE), edits).unwrap();
    let test = Test::open_folder(cx, folder, |backends| backends);
    test.edit(cx);
    let note = "The font \u{201c}No Such Font\u{201d} is not installed. Another one is used.";
    settle(cx, "the note", |cx| {
        test.act(cx, |_, _| {});
        test.has_label(cx, note)
    });
    // It is drawn all the same, and another one is no trouble.
    test.boxed(cx, 0);
    test.click_label(cx, "Text (1)");
    test.click_on(cx, ("text", 0_usize));
    test.press(cx, &["delete"]);
    assert!(!test.has_label(cx, note));
}

#[gpui_kit::test]
fn only_the_video_of_a_text_is_drawn_on(cx: &mut TestAppContext) {
    let test = open(cx);
    test.add(cx, "Hello");
    test.press(cx, &[mod_key!("s")]);
    settle(cx, "the save", |cx| {
        test.act(cx, |_, _| {});
        !test.app.services.exports.is_busy() && !test.edits("one").versions.is_empty()
    });
    let asked = test.app.writer.asked();
    let drawn: Vec<_> = (asked.iter())
        .filter(|(ask, _)| ask.is_drawn_on())
        .map(|(ask, _)| ask.video.as_str())
        .collect();
    assert_eq!(drawn, ["Wide"]);
    assert_eq!(
        test.edits("one").versions[0].edit.as_ref().unwrap().texts,
        test.texts(cx)
    );
}

/// A new text stands in the middle, where it snaps: the first bit of a slow drag changes nothing.
#[gpui_kit::test]
fn a_drag_that_begins_slowly_is_one_step_too(cx: &mut TestAppContext) {
    let test = open(cx);
    // So long that only its middle is near a line, in any font.
    test.add(cx, "Hello, all of you out there");
    let start = test.texts(cx);
    let slowly = |cx: &mut TestAppContext, is_let_go: bool| {
        let from = test.boxed(cx, 0).center();
        let left = Some(MouseButton::Left);
        test.act(cx, |window, cx| {
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
        });
        test.act(cx, |window, cx| {
            window.pointer_move(from + point(px(4.0), px(0.0)), left, cx);
        });
        assert_eq!(test.texts(cx), start, "it has snapped");
        test.act(cx, |window, cx| {
            window.pointer_move(from + point(px(40.0), px(0.0)), left, cx);
            window.pointer_move(from + point(px(60.0), px(0.0)), left, cx);
        });
        assert_ne!(test.texts(cx), start);
        if is_let_go {
            test.act(cx, |window, cx| {
                window.pointer_up(from, MouseButton::Left, cx);
            });
        }
    };
    slowly(cx, true);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx), start);
    slowly(cx, false);
    test.press(cx, &["escape"]);
    assert_eq!(test.texts(cx), start);
    // One that never left its place gives up nothing.
    let from = test.boxed(cx, 0).center();
    test.pull(cx, from, (4.0, 0.0), Modifiers::default(), false);
    test.press(cx, &["escape"]);
    assert_eq!(test.texts(cx), start);
}

#[gpui_kit::test]
fn undoing_lets_go_of_what_is_held(cx: &mut TestAppContext) {
    let test = open(cx);
    test.add(cx, "Hello");
    let start = test.texts(cx);
    let left = Some(MouseButton::Left);
    let from = test.boxed(cx, 0).center();
    test.pull(cx, from, (50.0, -50.0), Modifiers::alt(), false);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx), start);
    test.act(cx, |window, cx| {
        window.pointer_move(from + point(px(70.0), px(-70.0)), left, cx);
    });
    assert_eq!(test.texts(cx), start);
    test.press(cx, &["escape"]);
    assert_eq!(test.texts(cx), start, "no step from before is taken back");
    test.act(cx, |window, cx| {
        window.pointer_up(from, MouseButton::Left, cx);
    });

    // A bar goes on in a step of its own, and so does an end of the recording.
    let bar = test.place_of(cx, ("timeline-bar", 0_usize)).unwrap();
    test.pull(cx, bar.center(), (100.0, 0.0), Modifiers::alt(), false);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx), start);
    test.act(cx, |window, cx| {
        window.pointer_move(bar.center() + point(px(160.0), px(0.0)), left, cx);
        window.pointer_up(bar.center(), MouseButton::Left, cx);
    });
    assert_ne!(test.texts(cx), start);
    test.press(cx, &[mod_key!("z")]);
    assert_eq!(test.texts(cx), start);
    let line = test.bounds(cx, "timeline");
    let edge = point(line.right() - px(8.0), line.top() + px(40.0));
    test.pull(cx, edge, (-100.0, 0.0), Modifiers::alt(), false);
    let end = |cx: &TestAppContext| test.ask(cx, |player| player.edit().end_ms);
    assert!(end(cx).is_some());
    test.press(cx, &[mod_key!("z")]);
    assert!(end(cx).is_none());
    test.act(cx, |window, cx| {
        window.pointer_move(edge - point(px(200.0), px(0.0)), left, cx);
        window.pointer_up(edge, MouseButton::Left, cx);
    });
    assert!(end(cx).is_some());
    test.press(cx, &[mod_key!("z")]);
    assert!(end(cx).is_none());
    assert_eq!(test.texts(cx), start);
}

#[gpui_kit::test]
fn fields_that_are_typed_into_follow_undo(cx: &mut TestAppContext) {
    let test = open(cx);
    cx.simulate_window_resize(test.window, size(px(1720.0), px(1200.0)));
    test.give_keys(cx);
    test.press(cx, &["t"]);
    test.type_in(cx, "Hello");
    // The button leaves the keyboard where it is.
    test.click(cx, "undo");
    assert_eq!(test.words(cx), ["Text"]);
    test.type_in(cx, "s");
    let [words] = &test.words(cx)[..] else {
        panic!("one text");
    };
    assert!(
        words.contains("Text") && !words.contains("Hello"),
        "{words}"
    );
    test.click(cx, "undo");
    assert_eq!(test.words(cx), ["Text"]);
    test.click(cx, "redo");
    assert_eq!(test.words(cx), [words.as_str()]);

    let letters = test.texts(cx)[0].height;
    test.set_number(cx, "Size of the letters in pixels", "20");
    test.click(cx, "undo");
    assert_eq!(test.texts(cx)[0].height, letters);
    // It holds the old size again, to which this is added.
    test.press(cx, &["end"]);
    test.type_in(cx, "0");
    let height = test.texts(cx)[0].height;
    assert!((height / letters - 10.0).abs() < 0.2, "{letters} {height}");
}

#[gpui_kit::test]
fn the_menu_of_a_selected_text_opens_with_a_key(cx: &mut TestAppContext) {
    let menus = |test: &Test| Menus(test.window);
    let test = open(cx);
    test.add(cx, "one");
    test.boxed(cx, 0);
    menus(&test).check_keys(cx, TOP_OF_ONE);
    // The player keeps the keyboard, and the keys are still about the text.
    test.press(cx, &["right"]);
    assert!(test.texts(cx)[0].x > 0.5);
    // With one video on the stage it does not get the menu instead.
    test.press(cx, &["1"]);
    test.boxed(cx, 0);
    menus(&test).check_keys(cx, TOP_OF_ONE);
    // At another time the text is not on the stage, and its bar has the menu.
    test.press(cx, &["end"]);
    settle(cx, "a picture without it", |cx| {
        test.act(cx, |_, _| {});
        test.place_of(cx, ("text-box", 0_usize)).is_none()
    });
    assert!(test.chosen(cx).is_some());
    menus(&test).check_keys(cx, TOP_OF_ONE);
}

/// The field with the words, if all of it is in view.
fn sees_words(test: &Test, cx: &mut TestAppContext) -> bool {
    let mut is_seen = false;
    // What scrolls gets there with the next picture of the window.
    for _ in 0..3 {
        test.act(cx, |window, _| {
            let all = window.elements().into_iter();
            let mut found = all.rev();
            let words = found.find(|element| element.label() == Some("Text to show"));
            is_seen = words.is_some_and(|words| words.visible());
        });
    }
    is_seen
}

#[gpui_kit::test]
fn what_has_the_keyboard_is_in_view(cx: &mut TestAppContext) {
    let test = open(cx);
    for (width, height) in [(1080.0, 720.0), (820.0, 520.0)] {
        cx.simulate_window_resize(test.window, size(px(width), px(height)));
        for _ in 0..4 {
            test.give_keys(cx);
            test.press(cx, &["t"]);
            assert!(sees_words(&test, cx), "typing at {width}x{height}");
            test.type_in(cx, "Hello");
        }
        test.press(cx, &["escape"]);
        let is_seen = |cx: &mut TestAppContext, row: usize| {
            let mut is_seen = false;
            for _ in 0..3 {
                test.act(cx, |window, _| {
                    let row = window.try_find(("text", row));
                    is_seen = row.is_some_and(|row| row.visible());
                });
            }
            is_seen
        };
        // From the top one down to the first that was added, and up again.
        let last = test.texts(cx).len() - 1;
        test.click_on(cx, ("text", last));
        for _ in 0..last {
            test.press(cx, &["down"]);
        }
        assert!(is_seen(cx, 0), "the last row at {width}x{height}");
        for _ in 0..last {
            test.press(cx, &["up"]);
        }
        assert!(is_seen(cx, last), "the first row at {width}x{height}");
        test.press(cx, &["enter"]);
        assert!(sees_words(&test, cx), "typing again at {width}x{height}");
    }
}
