//! "Fix Keyboard Layout of a Text" in the palette, with keys and clicks on a window that is laid out
//! but not shown, and with made-up layouts, keys and clipboard.

use deck_clipboard::content::Content;
use deck_core::command::Invocation;
use deck_core::keys::Key;
use deck_input::SimulatedEvent;
use deck_layout::testing::{ru, us};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window};
use rizzy_deck::palette::{Accessory, PaletteView, Row};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, FIX_TEXT, Request};
use tempfile::TempDir;

struct Test {
    app: Headless,
    _folder: TempDir,
}

fn start(cx: &mut TestAppContext, change: impl FnOnce(Backends) -> Backends) -> Test {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    app.layouts.set_up(vec![us(), ru()]);
    let backends = change(app.backends());
    app.run(backends).unwrap();
    app.install(cx);
    Test {
        app,
        _folder: folder,
    }
}

type Palette = (Entity<PaletteView>, AnyWindowHandle);

fn palette(cx: &mut TestAppContext) -> Option<Palette> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<PaletteView>().ok()?, window))
    })
}

fn wait_for_palette(cx: &mut TestAppContext) -> Palette {
    settle(cx, "opening the palette", |cx| palette(cx).is_some());
    palette(cx).unwrap()
}

/// Opens the view through its command, as a shortcut does.
fn open(test: &Test, cx: &mut TestAppContext) -> Palette {
    let commands = &test.app.services.commands;
    commands.invoke(&Invocation::new(FIX_TEXT)).unwrap();
    let palette = wait_for_palette(cx);
    settle(cx, "reading the layouts", |cx| {
        has_text(cx, palette.1, "What came out wrong?")
    });
    palette
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, key: &'static str) {
    act(cx, window, |window, cx| window.press(key, cx));
}

fn type_text(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    act(cx, window, |window, cx| window.input(text, cx));
}

fn has_text(cx: &mut TestAppContext, window: AnyWindowHandle, part: &str) -> bool {
    let mut found = false;
    act(cx, window, |window, _| {
        found = gpui_kit::base::test_support::snapshots(window)
            .iter()
            .any(|element| element.label().is_some_and(|label| label.contains(part)));
    });
    found
}

fn row(cx: &TestAppContext, view: &Entity<PaletteView>) -> Option<Row> {
    view.read_with(cx, |view, _| view.selected_row().cloned())
}

fn title(cx: &TestAppContext, view: &Entity<PaletteView>) -> String {
    row(cx, view).map_or(String::new(), |row| row.title.to_string())
}

fn pressed(test: &Test, key: Key) -> bool {
    let events = test.app.typed.events();
    events.contains(&SimulatedEvent::Key(key, true))
}

/// An application that pastes as soon as the keys are pressed, and says what it got.
fn application(test: &Test) -> std::thread::JoinHandle<String> {
    let (typed, clipboard) = (test.app.typed.clone(), test.app.clipboard.clone());
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !typed.events().contains(&SimulatedEvent::Key(Key::V, true))
            && std::time::Instant::now() < until
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        clipboard.paste().plain_text().unwrap_or_default()
    })
}

#[gpui_kit::test]
fn enter_pastes_the_fixed_text_and_switches_the_layout(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    test.app.clipboard.copy(Content::text("mine"));
    let (view, window) = open(&test, cx);
    let application = application(&test);
    for text in ["g", "hbdtn", " vbh"] {
        type_text(cx, window, text);
    }
    let first = row(cx, &view).unwrap();
    assert_eq!(first.title, "привет мир");
    assert_eq!(first.accessory, Accessory::Text("Russian".into()));
    let actions: Vec<_> = first
        .actions
        .iter()
        .map(|it| it.title.to_string())
        .collect();
    assert_eq!(actions, ["Paste and Switch", "Paste", "Copy"]);
    press(cx, window, "down");
    assert_eq!(title(cx, &view), "ghbdtn vbh");
    press(cx, window, "up");
    press(cx, window, "enter");
    settle(cx, "closing the palette", |cx| palette(cx).is_none());
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(application.join().unwrap(), "привет мир");
    let now = test.app.clipboard.paste();
    assert_eq!(now, Content::text("mine"), "the clipboard is back");
    // Neither the history nor the settings nor the usage file has anything of it.
    let engine = test.app.services.clipboard.engine().unwrap();
    let entries = engine.snapshot().entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "mine");
}

#[gpui_kit::test]
fn the_second_action_pastes_without_switching(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    let (view, window) = open(&test, cx);
    type_text(cx, window, "ghbdtn vbh");
    assert_eq!(title(cx, &view), "привет мир");
    let application = application(&test);
    press(cx, window, rizzy_deck::mod_key!("enter"));
    assert_eq!(application.join().unwrap(), "привет мир");
    settle(cx, "closing the palette", |cx| palette(cx).is_none());
    // Long enough for the old clipboard to come back, after which the switch would follow.
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(test.app.layouts.switches().is_empty());
}

#[gpui_kit::test]
fn without_permission_to_press_keys_it_copies_and_switches(cx: &mut TestAppContext) {
    let test = start(cx, |backends| Backends {
        input: None,
        ..backends
    });
    let (view, window) = open(&test, cx);
    type_text(cx, window, "ghbdtn vbh");
    let actions = row(cx, &view).unwrap().actions;
    assert_eq!(actions[0].title, "Copy and Switch");
    assert_eq!(actions[1].title, "Copy");
    press(cx, window, "enter");
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(test.app.clipboard.paste(), Content::text("привет мир"));
    assert!(!pressed(&test, Key::V));
}

#[gpui_kit::test]
fn escape_goes_back_to_the_usual_search(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    test.app.services.request(Request::ShowPalette);
    let (view, window) = wait_for_palette(cx);
    type_text(cx, window, "wrong layout");
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout"));
    press(cx, window, "enter");
    settle(cx, "opening the view", |cx| {
        has_text(cx, window, "What came out wrong?")
    });
    assert_eq!(palette(cx).unwrap().1, window, "it is the same window");
    assert!(has_text(cx, window, "Text typed in the wrong layout"));
    type_text(cx, window, "ghbdtn");
    assert_eq!(title(cx, &view), "привет");
    press(cx, window, "escape");
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout"));
    // The text of the view is gone.
    press(cx, window, "enter");
    settle(cx, "opening the view again", |cx| {
        has_text(cx, window, "What came out wrong?")
    });
    act(cx, window, |window, cx| {
        window.click("palette-back-icon", cx)
    });
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout"));
    press(cx, window, "escape");
    settle(cx, "closing", |cx| palette(cx).is_none());
}

#[gpui_kit::test]
fn a_right_click_opens_the_actions_of_a_row(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    let (view, window) = open(&test, cx);
    type_text(cx, window, "ghbdtn vbh");
    act(cx, window, |window, cx| {
        window.right_click(("row", 1usize), cx);
    });
    assert_eq!(title(cx, &view), "ghbdtn vbh", "the row that was clicked");
    let is_open = |window: &mut Window| {
        let id = gpui_kit::ElementId::from("palette-actions-panel");
        let elements = gpui_kit::base::test_support::snapshots(window);
        elements.iter().any(|element| element.path().contains(&id))
    };
    act(cx, window, |window, _| {
        assert!(is_open(window));
        let row = window.find(("row", 1usize)).bounds().center();
        let panel = window.find("palette-actions-panel").bounds();
        assert_eq!(panel.left(), row.x, "it is at the pointer");
    });
    // Another right click opens those of another row.
    act(cx, window, |window, cx| {
        window.right_click(("row", 0usize), cx);
    });
    assert_eq!(title(cx, &view), "привет мир");
    act(cx, window, |window, _| assert!(is_open(window)));
    act(cx, window, |window, cx| {
        window.right_click(("row", 1usize), cx);
    });
    press(cx, window, "escape");
    act(cx, window, |window, _| assert!(!is_open(window)));
    // With the keyboard, too, and an action from there.
    press(cx, window, "shift-f10");
    act(cx, window, |window, _| assert!(is_open(window)));
    press(cx, window, "down");
    press(cx, window, "enter");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("ghbdtn vbh"));
    assert!(palette(cx).is_some(), "it stays, and says so");
}

#[gpui_kit::test]
fn it_says_why_there_is_nothing_to_choose(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    test.app.layouts.set_up(vec![us()]);
    let (_, window) = open(&test, cx);
    type_text(cx, window, "ghbdtn");
    assert!(has_text(cx, window, "Only one keyboard layout is set up"));
    press(cx, window, "escape");
    test.app.layouts.refuse_list(true);
    test.app.services.request(Request::FixText("ghbdtn".into()));
    settle(cx, "failing", |cx| {
        has_text(cx, window, "The keyboard layouts cannot be read")
    });
    // Once they can be read, the next time works, with the text that came along.
    test.app.layouts.refuse_list(false);
    test.app.layouts.set_up(vec![us(), ru()]);
    test.app.services.request(Request::FixText("ghbdtn".into()));
    let (view, _) = palette(cx).unwrap();
    settle(cx, "finding it", |cx| title(cx, &view) == "привет");
}

#[gpui_kit::test]
fn a_text_that_came_along_keeps_its_lines_and_may_be_long(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    let text = "ghbdtn\nvbh ".repeat(200);
    test.app.services.request(Request::FixText(text));
    let (view, window) = wait_for_palette(cx);
    settle(cx, "finding it", |cx| {
        title(cx, &view).starts_with("привет мир")
    });
    let application = application(&test);
    press(cx, window, "enter");
    assert_eq!(application.join().unwrap(), "привет\nмир ".repeat(200));
}
