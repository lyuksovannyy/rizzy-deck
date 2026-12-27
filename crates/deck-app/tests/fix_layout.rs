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
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::palette::{Accessory, PaletteView, Row};
use rizzy_deck::services::headless::{FakeDesktop, FakeEditor, Headless, settle};
use rizzy_deck::services::{Backends, FIX, FIX_TEXT, LayoutSettings, Request, ServiceId};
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
    type_text(cx, window, "keyboard layout of a text");
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout of a Text"));
    press(cx, window, "enter");
    settle(cx, "opening the view", |cx| {
        has_text(cx, window, "What came out wrong?")
    });
    assert_eq!(palette(cx).unwrap().1, window, "it is the same window");
    assert!(has_text(cx, window, "Text typed in the wrong layout"));
    type_text(cx, window, "ghbdtn");
    assert_eq!(title(cx, &view), "привет");
    press(cx, window, "escape");
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout of a Text"));
    // The text of the view is gone.
    press(cx, window, "enter");
    settle(cx, "opening the view again", |cx| {
        has_text(cx, window, "What came out wrong?")
    });
    act(cx, window, |window, cx| {
        window.click("palette-back-icon", cx)
    });
    assert!(title(cx, &view).starts_with("Fix Keyboard Layout of a Text"));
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
    test.app
        .services
        .request(Request::FixText("ghbdtn".to_owned().into()));
    settle(cx, "failing", |cx| {
        has_text(cx, window, "The keyboard layouts cannot be read")
    });
    // Once they can be read, the next time works, with the text that came along.
    test.app.layouts.refuse_list(false);
    test.app.layouts.set_up(vec![us(), ru()]);
    test.app
        .services
        .request(Request::FixText("ghbdtn".to_owned().into()));
    let (view, _) = palette(cx).unwrap();
    settle(cx, "finding it", |cx| title(cx, &view) == "привет");
}

#[gpui_kit::test]
fn a_text_that_came_along_keeps_its_lines_and_may_be_long(cx: &mut TestAppContext) {
    let test = start(cx, |backends| backends);
    let text = "ghbdtn\nvbh ".repeat(200);
    test.app.services.request(Request::FixText(text.into()));
    let (view, window) = wait_for_palette(cx);
    settle(cx, "finding it", |cx| {
        title(cx, &view).starts_with("привет мир")
    });
    let application = application(&test);
    press(cx, window, "enter");
    assert_eq!(application.join().unwrap(), "привет\nмир ".repeat(200));
}

/// The application with an editor in front that has a text in it.
fn start_with_editor(cx: &mut TestAppContext) -> (Test, FakeEditor) {
    let desktop = FakeDesktop::default();
    desktop.focus_app("org.kde.kate");
    let mut test = start(cx, |backends| Backends {
        windows: Some(desktop.opener()),
        ..backends
    });
    test.app.desktop = desktop;
    let input = test.app.services.input.clone();
    settle(cx, "the focused window", |_| {
        input.focused_window().is_ok_and(|window| window.is_some())
    });
    test.app.clipboard.copy(Content::text("mine"));
    let editor = FakeEditor::open(&test.app.typed, &test.app.clipboard);
    (test, editor)
}

fn invoke(test: &Test, command: &str) {
    let commands = &test.app.services.commands;
    commands.invoke(&Invocation::new(command)).unwrap();
}

#[gpui_kit::test]
fn the_command_fixes_the_selection(cx: &mut TestAppContext) {
    let (test, editor) = start_with_editor(cx);
    editor.select("ghbdtn vbh");
    // A key that is held repeats the shortcut.
    for _ in 0..3 {
        invoke(&test, FIX);
    }
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(editor.pasted(), ["привет мир"]);
    assert_eq!(editor.copies(), 1);
    assert_eq!(test.app.clipboard.paste(), Content::text("mine"));
    assert!(palette(cx).is_none());
}

#[gpui_kit::test]
fn the_command_fixes_the_selection_from_the_palette_too(cx: &mut TestAppContext) {
    let (test, editor) = start_with_editor(cx);
    editor.select("ghbdtn vbh");
    test.app.services.request(Request::ShowPalette);
    let (view, window) = wait_for_palette(cx);
    type_text(cx, window, "Fix Keyboard Layout");
    assert_eq!(title(cx, &view), "Fix Keyboard Layout");
    press(cx, window, "enter");
    settle(cx, "closing the palette", |cx| palette(cx).is_none());
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(editor.pasted(), ["привет мир"]);
}

#[gpui_kit::test]
fn a_selection_that_is_not_clear_is_asked_and_replaced(cx: &mut TestAppContext) {
    let (test, editor) = start_with_editor(cx);
    editor.select("ghbdtn2");
    invoke(&test, FIX);
    let (view, window) = wait_for_palette(cx);
    settle(cx, "finding it", |cx| title(cx, &view) == "привет2");
    // The clipboard is the user's again while they choose.
    assert_eq!(test.app.clipboard.paste(), Content::text("mine"));
    press(cx, window, "enter");
    settle(cx, "closing the palette", |cx| palette(cx).is_none());
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(editor.pasted(), ["привет2"]);
    assert_eq!(editor.copies(), 2, "it looks whether it is still selected");
    assert_eq!(test.app.clipboard.paste(), Content::text("mine"));

    // Now nothing is selected any more when the user has chosen.
    editor.select("hello world");
    invoke(&test, FIX);
    let (view, window) = wait_for_palette(cx);
    settle(cx, "finding it", |cx| title(cx, &view) == "hello world");
    editor.deselect();
    press(cx, window, "down");
    let chosen = title(cx, &view);
    press(cx, window, "enter");
    settle(cx, "copying", |_| {
        test.app.clipboard.paste() == Content::text(&*chosen)
    });
    assert_eq!(editor.pasted().len(), 1);
}

#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn what_is_selected_in_a_terminal_is_only_copied(cx: &mut TestAppContext) {
    let (test, _editor) = start_with_editor(cx);
    test.app.desktop.focus_app("org.kde.konsole");
    let input = test.app.services.input.clone();
    settle(cx, "the terminal", |_| {
        input.focused_window().unwrap().unwrap().app_id == "org.kde.konsole"
    });
    test.app.clipboard.select(Some("ghbdtn vbh"));
    invoke(&test, FIX);
    let (view, window) = wait_for_palette(cx);
    settle(cx, "finding it", |cx| title(cx, &view) == "привет мир");
    let actions = row(cx, &view).unwrap().actions;
    assert_eq!(actions[0].title, "Copy and Switch");
    press(cx, window, "enter");
    settle(cx, "switching", |_| test.app.layouts.switches() == [1]);
    assert_eq!(test.app.clipboard.paste(), Content::text("привет мир"));
    assert!(test.app.typed.events().is_empty());
}

fn in_row(cx: &mut TestAppContext, window: AnyWindowHandle, key: &str) -> Vec<String> {
    let row = gpui_kit::SharedString::from(format!("setting-keyboard_layout.{key}"));
    let row = gpui_kit::ElementId::from(row);
    let mut found = Vec::new();
    act(cx, window, |window, _| {
        found = gpui_kit::base::test_support::snapshots(window)
            .iter()
            .filter(|element| element.path().contains(&row))
            .filter_map(|element| element.label().map(ToString::to_string))
            .collect();
    });
    found
}

#[gpui_kit::test]
fn the_settings_have_a_section_with_the_shortcut_and_the_apps(cx: &mut TestAppContext) {
    let (test, _editor) = start_with_editor(cx);
    let services = test.app.services.clone();
    let settings = || services.settings.get::<LayoutSettings>();
    let (page, window) = test.app.open_page::<SettingsPage>(cx);
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| {
            page.show_section("keyboard_layout", window, cx)
        });
    });
    assert!(has_text(cx, window, "Keyboard layout fixing"));
    let says = |cx: &mut TestAppContext, key: &str, part: &str| {
        in_row(cx, window, key)
            .iter()
            .any(|text| text.contains(part))
    };
    assert!(says(cx, "shortcut", "Pause is a good key"));
    // The window of the test says nothing about it.
    assert!(says(cx, "skip_fullscreen", "does not say"));
    let mut told = services.input.focused_window().unwrap().unwrap();
    told.fullscreen = Some(false);
    for (guesses, part) in [(false, "full-screen videos"), (true, "a guess from")] {
        test.app.desktop.guess_fullscreen(guesses);
        test.app.desktop.focus(Some(told.clone()));
        settle(cx, part, |cx| {
            act(cx, window, |_, cx| page.update(cx, |_, cx| cx.notify()));
            says(cx, "skip_fullscreen", part)
        });
    }
    settle(cx, "the names of the layouts", |cx| {
        says(cx, "languages", &format!("us ({})", us().name))
    });

    // A line that cannot be read is told at once, and in the diagnostics.
    let wrong = vec!["us = en".to_owned()];
    (services.settings)
        .update::<LayoutSettings>(|it| it.languages = wrong)
        .unwrap();
    settle(cx, "the problem", |cx| {
        says(cx, "languages", "is not a layout")
    });
    settle(cx, "the diagnostic", |_| {
        !services.diagnostics.of(ServiceId::Settings).is_empty()
    });

    // The list opens, and an entry has a menu on a right click and on the keyboard.
    let count = settings().ignored_apps.len();
    let first = settings().ignored_apps[0].clone();
    act(cx, window, |window, cx| window.click("edit-apps", cx));
    assert!(says(cx, "ignored_apps", &first));
    act(cx, window, |window, cx| {
        window.right_click(("entry", 0usize), cx)
    });
    press(cx, window, "down");
    press(cx, window, "enter");
    settle(cx, "removing it", |_| {
        settings().ignored_apps.len() == count - 1
    });
    assert!(!settings().ignored_apps.contains(&first));
    act(cx, window, |window, cx| window.click("edit-apps", cx));
    act(cx, window, |window, _| {
        assert!(window.try_find(("entry", 0usize)).is_none())
    });
}

/// The lists of texts have a menu for each entry, like the list of the apps.
#[gpui_kit::test]
fn a_layout_to_leave_out_is_removed_with_a_right_click(cx: &mut TestAppContext) {
    let (test, _editor) = start_with_editor(cx);
    let settings = test.app.services.settings.clone();
    let skipped = || settings.get::<LayoutSettings>().skipped_layouts;
    let (page, window) = test.app.open_page::<SettingsPage>(cx);
    act(cx, window, |window, cx| {
        page.update(cx, |page, cx| {
            page.show_section("keyboard_layout", window, cx)
        });
    });
    settings
        .update::<LayoutSettings>(|it| it.skipped_layouts = vec!["de".into(), "ua".into()])
        .unwrap();
    settle(cx, "the entries", |cx| {
        let shown = in_row(cx, window, "skipped_layouts");
        shown.iter().any(|text| text.contains("ua"))
    });
    act(cx, window, |window, cx| {
        window.right_click(("item", 1usize), cx)
    });
    press(cx, window, "down");
    press(cx, window, "enter");
    settle(cx, "removing it", |_| skipped() == ["de"]);
}

/// The shortcut is no setting of the store, and the palette finds it all the same.
#[gpui_kit::test]
fn the_palette_finds_the_shortcut(cx: &mut TestAppContext) {
    let (test, _editor) = start_with_editor(cx);
    test.app.services.request(Request::ShowPalette);
    let (view, window) = wait_for_palette(cx);
    type_text(cx, window, "Fix the selected text");
    settle(cx, "finding it", |cx| {
        title(cx, &view) == "Fix the selected text"
    });
    press(cx, window, "enter");
    let mut settings = None;
    settle(cx, "opening the settings", |cx| {
        settings = cx.windows().into_iter().find(|it| *it != window);
        settings.is_some_and(|window| !in_row(cx, window, "shortcut").is_empty())
    });
}

#[gpui_kit::test]
fn the_search_of_the_settings_finds_them(cx: &mut TestAppContext) {
    let (test, _editor) = start_with_editor(cx);
    let (_, window) = test.app.open_page::<SettingsPage>(cx);
    for (text, key) in [
        ("punto shortcut", "shortcut"),
        ("ghbdtn", "shortcut"),
        ("leave alone", "ignored_apps"),
        ("full-screen apps", "skip_fullscreen"),
        ("switch the keyboard layout", "switch_after"),
        ("languages of your layouts", "languages"),
        ("layouts to leave out", "skipped_layouts"),
    ] {
        press(cx, window, rizzy_deck::mod_key!("f"));
        press(cx, window, rizzy_deck::mod_key!("a"));
        type_text(cx, window, text);
        assert!(!in_row(cx, window, key).is_empty(), "{text}");
    }
    // A setting that the palette leads to is shown there.
    rizzy_deck::services::Services::request(
        &test.app.services,
        Request::OpenSetting(Some("keyboard_layout.ignored_apps".into())),
    );
    settle(cx, "opening it", |cx| {
        !in_row(cx, window, "switch_after").is_empty()
    });
}
