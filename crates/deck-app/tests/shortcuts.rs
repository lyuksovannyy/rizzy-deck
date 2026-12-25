//! The Shortcuts page, the Diagnostics view, and the welcome, over stand-ins for the system.

use deck_core::command::Command;
use deck_core::settings::Appearance;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BackendKind, BackendStatus, BindingState, HotkeyStatus};
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window, px, size};
use rizzy_deck::pages;
use rizzy_deck::pages::shortcuts::{ShortcutsPage, View, WelcomeSettings, greet, open_diagnostics};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Diagnostic, ServiceError, ServiceId, ShortcutOwner};
use rizzy_deck::shell::MainWindow;
use std::path::Path;
use std::sync::Arc;

fn keys(text: &str) -> Shortcut {
    text.parse().unwrap()
}

fn act<T>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> T,
) -> T {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let result = f(window, cx);
            window.render_frame(cx);
            result
        })
        .unwrap();
    cx.run_until_parked();
    result
}

/// An element of the row of a command, or the row itself with `None`.
fn find(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    row: &str,
    id: Option<&'static str>,
) -> Option<ElementSnapshot> {
    let row = row.to_owned();
    act(cx, window, |window, _| match id {
        None => window.try_find(row),
        Some(id) => {
            window.try_find(row.clone())?;
            window.within(row).try_find(id)
        }
    })
}

fn label(cx: &mut TestAppContext, window: AnyWindowHandle, row: &str, id: &'static str) -> String {
    let found = find(cx, window, row, Some(id));
    found.map_or(String::new(), |found| {
        found.label().unwrap_or_default().to_owned()
    })
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, row: &'static str, id: &'static str) {
    act(cx, window, |window, cx| window.within(row).click(id, cx));
}

/// Two commands with a shortcut and one without, whose row is at the top.
fn register_commands(app: &Headless) {
    let commands = &app.services.commands;
    for (id, title, shortcut) in [
        ("aaa.one", "First", Some("Ctrl+F1")),
        ("aaa.two", "Second", Some("Ctrl+F2")),
        ("aaa.three", "Third", None),
    ] {
        let mut command = Command::new(id, title).with_category("AAA");
        command.default_shortcut = shortcut.map(keys);
        commands.register(command, Arc::new(|_: &_| Ok(())));
    }
}

fn open(
    cx: &mut TestAppContext,
    folder: &Path,
) -> (
    Headless,
    ShortcutOwner,
    Entity<ShortcutsPage>,
    AnyWindowHandle,
) {
    let app = Headless::start(folder).unwrap();
    app.install(cx);
    register_commands(&app);
    let owner = app.services.shortcuts.owner("voices");
    owner.register("robot", keys("F13"), "Robot voice").unwrap();
    assert!(app.keys.wait_for(|bound| {
        let has = |id: &str| bound.iter().any(|spec| spec.id == id);
        has("command:aaa.one") && has("voices:robot")
    }));
    let (page, window) = app.open_page::<ShortcutsPage>(cx);
    settle(cx, "the health", |cx| {
        label(cx, window, "command-aaa.one", "note") == "Active"
    });
    (app, owner, page, window)
}

/// Presses the keys of a new shortcut for a command.
fn record(
    cx: &mut TestAppContext,
    app: &Headless,
    window: AnyWindowHandle,
    row: &'static str,
    shortcut: &str,
) {
    click(cx, window, row, "record");
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys(shortcut)))
    });
}

fn bound(app: &Headless, id: &str) -> Option<Shortcut> {
    app.services.shortcuts.of(&id.into())
}

#[gpui_kit::test]
fn a_recorded_shortcut_is_in_force_and_can_be_reset(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    assert!(find(cx, window, "command-aaa.three", Some("reset")).is_none());
    record(cx, &app, window, "command-aaa.three", "Ctrl+F3");
    settle(cx, "the change", |_| {
        bound(&app, "aaa.three") == Some(keys("Ctrl+F3"))
    });
    assert!(app.keys.wait_for(|specs| {
        (specs.iter())
            .any(|spec| spec.id == "command:aaa.three" && spec.shortcut == keys("Ctrl+F3"))
    }));
    settle(cx, "the note", |cx| {
        label(cx, window, "command-aaa.three", "note") == "Active"
    });
    click(cx, window, "command-aaa.three", "reset");
    assert_eq!(bound(&app, "aaa.three"), None);

    // Removing is a choice, too.
    click(cx, window, "command-aaa.one", "clear");
    assert_eq!(bound(&app, "aaa.one"), None);
    // A choice outlives the process.
    app.services.save_settings();
    let stored = std::fs::read_to_string(app.services.settings.path().unwrap()).unwrap();
    assert!(stored.contains("aaa.one"), "{stored}");
}

#[gpui_kit::test]
fn taken_keys_are_replaced_only_when_the_user_says_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let row = "command-aaa.three";
    record(cx, &app, window, row, "Ctrl+F1");
    settle(cx, "the question", |cx| {
        label(cx, window, row, "conflict").contains("First")
    });
    // Nobody records any more, or no key would reach the buttons.
    assert!(!app.keys.finish_capture(Ok(keys("Ctrl+F9"))));
    act(cx, window, |window, cx| window.press("escape", cx));
    assert!(find(cx, window, row, Some("conflict")).is_none());
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F1")));
    assert_eq!(bound(&app, "aaa.three"), None);

    // The keyboard is back at the field, and then on the button that replaces.
    act(cx, window, |window, cx| window.press("enter", cx));
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("Ctrl+F1")))
    });
    settle(cx, "the question", |cx| {
        find(cx, window, row, Some("conflict")).is_some()
    });
    act(cx, window, |window, cx| window.press("enter", cx));
    assert_eq!(bound(&app, "aaa.one"), None);
    assert_eq!(bound(&app, "aaa.three"), Some(keys("Ctrl+F1")));

    // Its default has gone to the other one.
    settle(cx, "the reset button", |cx| {
        find(cx, window, "command-aaa.one", Some("reset")).is_some()
    });
    click(cx, window, "command-aaa.one", "reset");
    let question = label(cx, window, "command-aaa.one", "conflict");
    assert!(question.contains("Third"), "{question}");
    click(cx, window, "command-aaa.one", "replace");
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F1")));
    assert_eq!(bound(&app, "aaa.three"), None);
}

#[gpui_kit::test]
fn keys_of_a_voice_lead_to_the_mixer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, page, window) = open(cx, folder.path());
    assert!(find(cx, window, "owned-voices-robot", None).is_some());
    record(cx, &app, window, "command-aaa.three", "F13");
    settle(cx, "the question", |cx| {
        label(cx, window, "command-aaa.three", "conflict").contains("Mixer")
    });
    let row = "command-aaa.three";
    act(cx, window, |window, _| {
        assert!(window.within(row).try_find("replace").is_none());
    });
    click(cx, window, row, "open-owner");
    let main = main_window(cx, window);
    settle(cx, "the mixer", |cx| {
        let shown = main.read_with(cx, |main, _| main.current_view());
        shown.is_some_and(|shown| shown.entity_id() != page.entity_id())
    });
    assert_eq!(bound(&app, "aaa.three"), None);
}

#[gpui_kit::test]
fn search_and_the_filter_shorten_the_list(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_app, _owner, _page, window) = open(cx, folder.path());
    act(cx, window, |window, cx| window.click("only-bound", cx));
    assert!(find(cx, window, "command-aaa.three", None).is_none());
    assert!(find(cx, window, "command-aaa.one", None).is_some());
    act(cx, window, |window, cx| window.click("only-bound", cx));

    act(cx, window, |window, cx| {
        window.press(rizzy_deck::mod_key!("f"), cx);
        window.input("robot f13", cx);
    });
    assert!(find(cx, window, "command-aaa.one", None).is_none());
    assert!(find(cx, window, "owned-voices-robot", None).is_some());
    act(cx, window, |window, cx| window.input("zzz", cx));
    act(cx, window, |window, cx| window.click("clear-search", cx));

    // From the search field into the rows and back.
    act(cx, window, |window, cx| {
        window.press("down", cx);
        window.press("down", cx);
        assert_eq!(
            window.within("command-aaa.three").find("record").focused(),
            Some(true)
        );
        window.press("up", cx);
        window.press("up", cx);
        assert_eq!(window.find("shortcuts-search").focused(), Some(true));
    });
}

#[gpui_kit::test]
fn everything_can_be_reset_at_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, owner, _page, window) = open(cx, folder.path());
    let shortcuts = &app.services.shortcuts;
    let bind = |id: &str, to: Option<&str>| {
        let refuse = rizzy_deck::services::OnConflict::Refuse;
        shortcuts.bind(&id.into(), to.map(keys), refuse).unwrap();
    };
    // The two exchange their keys, which one after the other could not take back.
    bind("aaa.one", None);
    bind("aaa.two", Some("Ctrl+F1"));
    bind("aaa.one", Some("Ctrl+F2"));
    cx.run_until_parked();
    act(cx, window, |window, cx| window.click("reset-all", cx));
    act(cx, window, |window, cx| window.click("keep", cx));
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F2")));
    act(cx, window, |window, cx| window.click("reset-all", cx));
    act(cx, window, |window, cx| window.click("confirm-reset", cx));
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F1")));
    assert_eq!(bound(&app, "aaa.two"), Some(keys("Ctrl+F2")));

    // A voice keeps its keys, and the user hears who has none now.
    bind("aaa.one", None);
    owner
        .register("robot", keys("Ctrl+F1"), "Robot voice")
        .unwrap();
    let left = shortcuts.reset_all().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].1.title, "Robot voice");
    assert_eq!(bound(&app, "aaa.one"), None);
}

fn wayland(status: &mut HotkeyStatus) {
    status.backends = vec![
        BackendStatus {
            backend: BackendKind::Portal,
            available: true,
            message: "Registers keys with the desktop.".into(),
        },
        BackendStatus {
            backend: BackendKind::Evdev,
            available: false,
            message: "Reading keys and mouse buttons needs the \"input\" group. Run \"sudo \
                      usermod -aG input $USER\", then log out and in again."
                .into(),
        },
    ];
    status.capture_problem = Some(status.backends[1].message.clone());
}

#[gpui_kit::test]
fn the_situation_of_the_system_is_explained(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    app.keys.report(|status| {
        wayland(status);
        for binding in &mut status.bindings {
            binding.backend = Some(BackendKind::Portal);
            if binding.id == "command:aaa.two" {
                binding.state = BindingState::Failed;
                binding.reason = "The desktop gave it no keys.".into();
            }
        }
    });
    settle(cx, "the server", |cx| {
        label(cx, window, "command-aaa.one", "note") == "Active through the desktop"
    });
    assert_eq!(
        label(cx, window, "command-aaa.two", "note"),
        "The desktop gave it no keys."
    );
    let line = |cx: &mut TestAppContext| label(cx, window, "system-panel", "system");
    assert!(line(cx).contains("Mouse buttons need access"));
    act(cx, window, |window, cx| {
        assert!(window.try_find("Input devices").is_none());
        window.click("system", cx);
        window.find("Input devices");
        window.click("remedy", cx);
    });
    settle(cx, "the settings", |_| app.keys.settings_opened() == 1);
    act(cx, window, |window, cx| {
        window
            .within("copy-advice-Input devices-1")
            .click("copy", cx);
    });
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("sudo usermod -aG input $USER"));

    // A question of the desktop is urgent.
    app.keys.report(|status| {
        wayland(status);
        status.bindings[0].state = BindingState::WaitingForUser;
    });
    settle(cx, "the question", |cx| line(cx).contains("dialog"));
}

fn without_shortcuts(app: &mut Headless) {
    let backends = Backends {
        shortcuts: Some(Arc::new(|| {
            let error = ServiceError::unavailable(ServiceId::Shortcuts, "no session bus");
            Err(error.with_fix("start a desktop session"))
        })),
        ..app.backends()
    };
    app.run(backends).unwrap();
}

#[gpui_kit::test]
fn without_the_service_shortcuts_can_still_be_chosen(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    without_shortcuts(&mut app);
    app.install(cx);
    register_commands(&app);
    let (_page, window) = app.open_page::<ShortcutsPage>(cx);
    settle(cx, "the reason", |cx| {
        find(cx, window, "unavailable", None).is_some()
    });
    let problem = find(cx, window, "unavailable", Some("problem-Shortcuts-start")).unwrap();
    assert_eq!(problem.label(), Some("Error: No session bus."));
    // The keys come from the window then.
    click(cx, window, "command-aaa.three", "record");
    act(cx, window, |window, cx| window.press("ctrl-f4", cx));
    assert_eq!(bound(&app, "aaa.three"), Some(keys("Ctrl+F4")));
}

#[gpui_kit::test]
fn problems_come_and_go_and_lead_somewhere(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, page, window) = open(cx, folder.path());
    let found = &app.services.diagnostics;
    for problem in found.list() {
        found.clear(problem.service, &problem.key);
    }
    settle(cx, "peace", |cx| {
        act(cx, window, |window, _| {
            window.try_find("problems").is_none()
        })
    });

    app.keys.refuse(keys("Ctrl+F2"));
    record(cx, &app, window, "command-aaa.three", "Ctrl+F3");
    settle(cx, "the indicator", |cx| {
        act(cx, window, |window, _| {
            let row = window.try_find("problems");
            row.is_some_and(|row| row.label() == Some("1 problem"))
        })
    });
    act(cx, window, |window, cx| window.click("problems", cx));
    settle(cx, "the view", |cx| {
        page.read_with(cx, |page, _| page.view() == View::Diagnostics)
    });
    let row = "problem-Shortcuts-binding:command:aaa.two";
    let text = label_of(cx, window, row);
    assert!(text.contains("\"Second\""), "{text}");
    click(cx, window, row, "fix");
    cx.run_until_parked();
    page.read_with(cx, |page, _| assert_eq!(page.view(), View::Shortcuts));
    let focused = find(cx, window, "command-aaa.two", Some("record")).unwrap();
    assert_eq!(focused.focused(), Some(true));

    // Another service, while the view is open.
    cx.update(open_diagnostics);
    settle(cx, "the view", |cx| find(cx, window, row, None).is_some());
    found.report(
        Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing")
            .with_fix("Plug it in."),
    );
    settle(cx, "the news", |cx| {
        find(cx, window, "problem-Audio-device", None).is_some()
    });
    found.clear(ServiceId::Audio, "device");
    settle(cx, "the good news", |cx| {
        find(cx, window, "problem-Audio-device", None).is_none()
    });
}

fn label_of(cx: &mut TestAppContext, window: AnyWindowHandle, row: &str) -> String {
    let found = find(cx, window, row, None);
    found.map_or(String::new(), |row| {
        row.label().unwrap_or_default().to_owned()
    })
}

#[gpui_kit::test]
fn a_command_opens_the_diagnostics(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, page, _window) = open(cx, folder.path());
    let invocation = deck_core::command::Invocation::new("diagnostics.open");
    app.services.commands.invoke(&invocation).unwrap();
    settle(cx, "the view", |cx| {
        page.read_with(cx, |page, _| page.view() == View::Diagnostics)
    });
}

// The welcome.

fn main_window(cx: &TestAppContext, window: AnyWindowHandle) -> Entity<MainWindow> {
    let root = window.downcast::<Root>().unwrap();
    let view = root.read_with(cx, |root, _| root.view().clone()).unwrap();
    view.downcast().unwrap()
}

fn open_main(cx: &mut TestAppContext) -> AnyWindowHandle {
    let page = pages::find("mixer").unwrap();
    cx.open_window(size(px(1000.0), px(700.0)), |window, cx| {
        let view = cx.new(|cx| MainWindow::new(page, window, cx));
        Root::new(view, window, cx)
    })
    .into()
}

#[gpui_kit::test]
fn the_welcome_is_shown_until_it_is_closed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    without_shortcuts(&mut app);
    app.install(cx);
    cx.update(greet);
    let window = open_main(cx);
    let is_shown = |cx: &mut TestAppContext, window| find(cx, window, "welcome", None).is_some();
    assert!(is_shown(cx, window));
    act(cx, window, |window, cx| {
        window.within("welcome").find("problem-Shortcuts-start");
        window.within("welcome").click("Blue", cx);
    });
    let accent = app.services.settings.get::<Appearance>().accent;
    assert_eq!(accent, deck_core::accent::Accent::Blue);
    act(cx, window, |window, cx| {
        window.within("welcome").click("record", cx);
        window.press("ctrl-f8", cx);
    });
    assert_eq!(bound(&app, "palette.toggle"), Some(keys("Ctrl+F8")));

    // It comes back as long as nobody has closed it.
    assert!(!app.services.settings.get::<WelcomeSettings>().closed);
    let again = open_main(cx);
    assert!(is_shown(cx, again));
    act(cx, again, |window, cx| window.click("done", cx));
    assert!(!is_shown(cx, again));
    let main = main_window(cx, again);
    assert!(main.read_with(cx, |main, _| main.current_view().is_some()));
    assert!(app.services.settings.get::<WelcomeSettings>().closed);
    let last = open_main(cx);
    assert!(!is_shown(cx, last));
}

#[gpui_kit::test]
fn opening_a_page_closes_the_welcome(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    cx.update(greet);
    let window = open_main(cx);
    act(cx, window, |window, cx| window.click("page-recorder", cx));
    assert!(find(cx, window, "welcome", None).is_none());
    assert!(app.services.settings.get::<WelcomeSettings>().closed);
}
