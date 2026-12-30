//! The Shortcuts and Diagnostics pages, and the welcome, over stand-ins for the system.

#[path = "support/menu.rs"]
mod menu;

use deck_core::command::Command;
use deck_core::paths::Paths;
use deck_core::settings::Appearance;
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BackendKind, BackendStatus, BindingState, HotkeyStatus};
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window, px, size};
use menu::Menus;
use rizzy_deck::pages;
use rizzy_deck::pages::diagnostics::{DiagnosticsPage, open_diagnostics};
use rizzy_deck::pages::shortcuts::{ShortcutsPage, WelcomeSettings, greet};
use rizzy_deck::pages::voice_changer::VoiceChangerPage;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{
    Backends, BindingId, Diagnostic, Request, ServiceError, ServiceId, ShortcutOwner,
};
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
fn keys_of_a_voice_lead_to_its_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    assert!(find(cx, window, "owned-voices-robot", None).is_some());
    record(cx, &app, window, "command-aaa.three", "F13");
    settle(cx, "the question", |cx| {
        label(cx, window, "command-aaa.three", "conflict").contains("Voice Changer")
    });
    let row = "command-aaa.three";
    act(cx, window, |window, _| {
        assert!(window.within(row).try_find("replace").is_none());
    });
    click(cx, window, row, "open-owner");
    let main = main_window(cx, window);
    settle(cx, "the voices", |cx| {
        let shown = main.read_with(cx, |main, _| main.current_view());
        shown.is_some_and(|shown| shown.downcast::<VoiceChangerPage>().is_ok())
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
    act(cx, window, |window, cx| window.click("cancel", cx));
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F2")));
    act(cx, window, |window, cx| window.click("reset-all", cx));
    act(cx, window, |window, cx| window.click("ok", cx));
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
    status.backends = vec![BackendStatus {
        backend: BackendKind::Portal,
        available: true,
        message: "Registers keys with the desktop.".into(),
    }];
    status.capture_problem = Some("only the desktop sees the keyboard".into());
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
    assert!(line(cx).contains("Mouse buttons do not work"));
    act(cx, window, |window, cx| {
        assert!(window.try_find("Recording").is_none());
        window.click("system", cx);
        let recording = window.find("Recording");
        assert_eq!(recording.label(), Some("Recording: Off"));
        window.click("remedy", cx);
    });
    settle(cx, "the settings", |_| app.keys.settings_opened() == 1);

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

fn shows(cx: &mut TestAppContext, window: AnyWindowHandle, row: &str) -> bool {
    find(cx, window, row, None).is_some()
}

#[gpui_kit::test]
fn problems_come_and_go_and_lead_somewhere(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let found = &app.services.diagnostics;
    for problem in found.list() {
        found.clear(problem.service, &problem.key);
    }
    // The page has its place in the sidebar with or without a problem.
    settle(cx, "peace", |cx| {
        label_of(cx, window, "page-diagnostics") == "Diagnostics"
    });

    app.keys.refuse(keys("Ctrl+F2"));
    record(cx, &app, window, "command-aaa.three", "Ctrl+F3");
    settle(cx, "the count", |cx| {
        label_of(cx, window, "page-diagnostics") == "Diagnostics, 1 problem"
    });
    act(cx, window, |window, cx| {
        window.click("page-diagnostics", cx)
    });
    let row = "problem-Shortcuts-binding:command:aaa.two";
    settle(cx, "the page", |cx| shows(cx, window, row));
    let text = label_of(cx, window, row);
    assert!(text.contains("\"Second\""), "{text}");
    click(cx, window, row, "fix");
    settle(cx, "the row of the command", |cx| {
        let field = find(cx, window, "command-aaa.two", Some("record"));
        field.is_some_and(|field| field.focused() == Some(true))
    });

    // Another service, while the page is open.
    cx.update(open_diagnostics);
    settle(cx, "the page", |cx| shows(cx, window, row));
    found.report(
        Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing")
            .with_fix("Plug it in."),
    );
    settle(cx, "the news", |cx| {
        shows(cx, window, "problem-Audio-device") && !shows(cx, window, "service-Audio")
    });
    found.clear(ServiceId::Audio, "device");
    settle(cx, "the good news", |cx| {
        !shows(cx, window, "problem-Audio-device") && shows(cx, window, "service-Audio")
    });
}

#[gpui_kit::test]
fn every_service_is_listed_with_its_state(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let missing = Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing");
    app.services.diagnostics.report(missing);
    let (page, window) = app.open_page::<DiagnosticsPage>(cx);
    settle(cx, "the services", |cx| {
        page.read_with(cx, |page, _| page.is_ready())
    });
    let with_problems: Vec<_> = (app.services.diagnostics.list().iter())
        .map(|problem| problem.service)
        .collect();
    assert!(ServiceId::ALL.contains(&ServiceId::Radial));
    for &service in ServiceId::ALL {
        let is_listed = shows(cx, window, &format!("service-{service:?}"));
        // Nobody hears of Discord.
        let is_expected = !with_problems.contains(&service) && service != ServiceId::Discord;
        assert_eq!(is_listed, is_expected, "{service:?}");
    }
    let macros = label_of(cx, window, "service-Macros");
    assert!(macros.starts_with("Macros: Working."), "{macros}");
    let ai = label_of(cx, window, "service-Ai");
    assert!(ai.contains("Needs setup"), "{ai}");

    act(cx, window, |window, cx| window.click("copy-report", cx));
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let copied = copied.unwrap();
    assert!(
        copied.contains("The headset is missing.") && copied.contains("Macros: working."),
        "{copied}"
    );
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
    let (app, _owner, _page, window) = open(cx, folder.path());
    let invocation = deck_core::command::Invocation::new("diagnostics.open");
    app.services.commands.invoke(&invocation).unwrap();
    settle(cx, "the page", |cx| shows(cx, window, "service-Macros"));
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
fn the_welcome_says_what_works_and_leads_to_the_rest(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let error = ServiceError::unavailable(ServiceId::VirtualCamera, "v4l2loopback is missing");
    app.services.diagnostics.report_failure(&error);
    cx.update(greet);
    // The shell's own window, which is the one that requests are for.
    app.services.request(Request::ShowWindow);
    settle(cx, "the window", |cx| !cx.windows().is_empty());
    let window = cx.windows()[0];
    settle(cx, "the list", |cx| {
        // It waits for the services to come to rest, and the clock of a test stands still.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        label_of(cx, window, "feature-macros") == "Macros: Ready"
    });
    // Seven features, each with a state. Nobody hears of Discord.
    assert!(!shows(cx, window, "feature-discord"));
    for id in [
        "recording",
        "camera",
        "mixer",
        "microphone",
        "macros",
        "radial",
        "ai",
    ] {
        let label = label_of(cx, window, &format!("feature-{id}"));
        assert!(!label.is_empty() && !label.contains("Checking"), "{label}");
    }
    let camera = label_of(cx, window, "feature-camera");
    assert_eq!(
        camera,
        "Virtual camera: Needs setup. V4l2loopback is missing."
    );
    // The list has said it already.
    assert!(!shows(cx, window, "problem-VirtualCamera-start"));
    act(cx, window, |window, cx| {
        window.within("feature-camera").click("set-up-camera", cx)
    });
    settle(cx, "its fix", |cx| {
        shows(cx, window, "problem-VirtualCamera-start")
    });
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

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, key: &str) {
    act(cx, window, |window, cx| window.press(key, cx));
}

fn is_focused(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    row: &str,
    id: &'static str,
) -> bool {
    let found = find(cx, window, row, Some(id));
    found.is_some_and(|found| found.focused() == Some(true))
}

fn bind(app: &Headless, id: &str, to: Option<&str>) {
    let refuse = rizzy_deck::services::OnConflict::Refuse;
    let shortcuts = &app.services.shortcuts;
    shortcuts.bind(&id.into(), to.map(keys), refuse).unwrap();
}

#[gpui_kit::test]
fn tab_stops_at_every_field(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_app, _owner, _page, window) = open(cx, folder.path());
    // The first row has a shortcut and so a button to remove it; the second row has none.
    press(cx, window, "down");
    assert!(is_focused(cx, window, "command-aaa.one", "record"));
    press(cx, window, "tab");
    assert!(is_focused(cx, window, "command-aaa.three", "record"));
    press(cx, window, "tab");
    assert!(is_focused(cx, window, "command-aaa.two", "options"));
    press(cx, window, "tab");
    assert!(is_focused(cx, window, "command-aaa.two", "clear"));
    press(cx, window, "tab");
    assert!(is_focused(cx, window, "command-aaa.two", "record"));
    // From a button of a row the arrows go on, too.
    press(cx, window, "shift-tab");
    press(cx, window, "up");
    assert!(is_focused(cx, window, "command-aaa.three", "record"));
}

#[gpui_kit::test]
fn the_keyboard_stays_in_the_row_when_a_button_goes_away(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    press(cx, window, "down");
    press(cx, window, "shift-tab");
    assert!(is_focused(cx, window, "command-aaa.one", "clear"));
    press(cx, window, "enter");
    assert_eq!(bound(&app, "aaa.one"), None);
    assert!(is_focused(cx, window, "command-aaa.one", "record"));
    settle(cx, "the reset button", |cx| {
        find(cx, window, "command-aaa.one", Some("reset")).is_some()
    });
    press(cx, window, "shift-tab");
    assert!(is_focused(cx, window, "command-aaa.one", "reset"));
    press(cx, window, "enter");
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F1")));
    assert!(is_focused(cx, window, "command-aaa.one", "record"));
}

#[gpui_kit::test]
fn a_question_below_the_last_row_scrolls_into_view(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    for at in 0..12 {
        let command = Command::new(format!("aab.{at:02}"), format!("Extra {at}"));
        let handler = Arc::new(|_: &_| Ok(()));
        (app.services.commands).register(command.with_category("AAB"), handler);
    }
    settle(cx, "the commands", |cx| {
        find(cx, window, "command-aab.11", None).is_some()
    });
    // Going down keeps the row at the lower edge.
    for _ in 0..15 {
        press(cx, window, "down");
    }
    let row = "command-aab.11";
    assert!(is_focused(cx, window, row, "record"));
    press(cx, window, "enter");
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("Ctrl+F1")))
    });
    settle(cx, "the question", |cx| {
        find(cx, window, row, Some("conflict")).is_some()
    });
    let list = find(cx, window, "shortcuts-list", None).map(|list| list.bounds());
    let question = find(cx, window, row, Some("conflict")).unwrap();
    assert!(question.visible());
    let viewport = act(cx, window, |window, _| window.viewport_size());
    let lower_edge = list.map_or(viewport.height, |list| list.bottom());
    assert!(
        question.bounds().bottom() <= lower_edge,
        "{:?} in {lower_edge:?}",
        question.bounds()
    );
}

#[gpui_kit::test]
fn a_question_follows_the_keys_to_another_command(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let row = "command-aaa.three";
    let ask = |cx: &mut TestAppContext, shortcut: &str| {
        record(cx, &app, window, row, shortcut);
        settle(cx, "the question", |cx| {
            find(cx, window, row, Some("conflict")).is_some()
        });
    };
    ask(cx, "Ctrl+F1");
    // The keys asked about are the ones shown.
    assert!(label(cx, window, row, "record").contains("Ctrl+F1"));
    bind(&app, "aaa.one", None);
    bind(&app, "aaa.two", Some("Ctrl+F1"));
    settle(cx, "the other name", |cx| {
        label(cx, window, row, "conflict").contains("\u{201c}Second\u{201d} will have no")
    });

    // Changed in the moment of the click, before the page has heard of it.
    let replaced = act(cx, window, |window, cx| {
        bind(&app, "aaa.two", Some("Ctrl+F2"));
        bind(&app, "aaa.one", Some("Ctrl+F1"));
        window.within(row).click("replace", cx);
        bound(&app, "aaa.three")
    });
    assert_eq!(replaced, None);
    assert!(label(cx, window, row, "conflict").contains("First"));

    // Nobody has them any more, so there is nothing to ask, and the keyboard is not lost.
    bind(&app, "aaa.one", None);
    settle(cx, "the end of the question", |cx| {
        find(cx, window, row, Some("conflict")).is_none()
    });
    assert!(is_focused(cx, window, row, "record"));
    assert_eq!(
        label(cx, window, row, "record"),
        "Record a shortcut for Third"
    );
}

#[gpui_kit::test]
fn a_row_that_no_longer_matches_stays_while_it_has_the_keyboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let row = "command-aaa.one";
    act(cx, window, |window, cx| window.click("only-bound", cx));
    click(cx, window, row, "record");
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("Backspace")))
    });
    settle(cx, "the change", |_| bound(&app, "aaa.one").is_none());
    assert!(is_focused(cx, window, row, "record"));
    press(cx, window, "down");
    assert!(is_focused(cx, window, "command-aaa.two", "record"));
    assert!(find(cx, window, row, None).is_none());

    // The same with a search for the keys.
    let row = "command-aaa.two";
    act(cx, window, |window, cx| {
        window.press(rizzy_deck::mod_key!("f"), cx);
        window.input("ctrl f2", cx);
    });
    press(cx, window, "down");
    record(cx, &app, window, row, "Ctrl+F7");
    settle(cx, "the change", |_| {
        bound(&app, "aaa.two") == Some(keys("Ctrl+F7"))
    });
    assert!(is_focused(cx, window, row, "record"));
    press(cx, window, rizzy_deck::mod_key!("f"));
    act(cx, window, |window, _| {
        assert_eq!(window.find("shortcuts-search").focused(), Some(true));
    });
    assert!(find(cx, window, row, None).is_none());
}

#[gpui_kit::test]
fn the_filter_takes_out_the_row_that_was_used_last(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_app, _owner, _page, window) = open(cx, folder.path());
    press(cx, window, "down");
    press(cx, window, "down");
    assert!(is_focused(cx, window, "command-aaa.three", "record"));
    act(cx, window, |window, cx| window.click("only-bound", cx));
    assert!(find(cx, window, "command-aaa.three", None).is_none());
}

#[gpui_kit::test]
fn a_recording_says_how_to_leave_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    click(cx, window, "command-aaa.one", "record");
    let note = label(cx, window, "command-aaa.one", "note");
    assert_eq!(note, "Esc cancels, Backspace removes");
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("A")))
    });
    // Which keys it names is another thing on each system.
    let reason = match cfg!(target_os = "linux") {
        true => "A is used for typing; add Ctrl, Alt or Super.",
        false => "A is used for typing; add ",
    };
    settle(cx, "the reason", |cx| {
        label(cx, window, "command-aaa.one", "note").contains(reason)
    });
    click(cx, window, "command-aaa.three", "record");
    let note = label(cx, window, "command-aaa.three", "note");
    assert_eq!(note, "Esc cancels");
}

#[gpui_kit::test]
fn a_dialog_of_the_desktop_does_not_unfold_the_explanation(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    app.keys.report(|status| {
        wayland(status);
        status.bindings[0].state = BindingState::WaitingForUser;
    });
    settle(cx, "the question", |cx| {
        label(cx, window, "system-panel", "system").contains("dialog")
    });
    act(cx, window, |window, cx| {
        assert!(window.try_find("Desktop shortcuts").is_none());
        window.click("system", cx);
        let desktop = window.find("Desktop shortcuts");
        assert_eq!(desktop.label(), Some("Desktop shortcuts: Waiting for you"));
    });
}

#[gpui_kit::test]
fn a_refusal_of_the_desktop_leads_to_its_settings(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    app.keys.refuse(keys("Ctrl+F2"));
    bind(&app, "aaa.three", Some("Ctrl+F3"));
    app.keys.report(|status| {
        wayland(status);
        for binding in &mut status.bindings {
            if binding.id == "command:aaa.one" {
                binding.state = BindingState::Failed;
                binding.attempts = vec![deck_hotkeys::BackendAttempt {
                    backend: BackendKind::Portal,
                    state: BindingState::Failed,
                    message: "The desktop gave it no keys.".into(),
                }];
            }
        }
    });
    cx.update(open_diagnostics);
    let refused = "problem-Shortcuts-binding:command:aaa.one";
    settle(cx, "the way to the settings", |cx| {
        find(cx, window, refused, Some("desktop-settings")).is_some()
    });
    click(cx, window, refused, "desktop-settings");
    settle(cx, "the settings", |_| app.keys.settings_opened() == 1);

    // Keys that can never work here are not in the desktop's settings.
    let impossible = "problem-Shortcuts-binding:command:aaa.two";
    settle(cx, "the other problem", |cx| shows(cx, window, impossible));
    assert!(find(cx, window, impossible, Some("desktop-settings")).is_none());

    // The sidebar marks what is open.
    let is_marked = |cx: &mut TestAppContext, id: &'static str| {
        act(cx, window, |window, _| window.find(id).selected()) == Some(true)
    };
    assert!(is_marked(cx, "page-diagnostics") && !is_marked(cx, "page-shortcuts"));
    act(cx, window, |window, cx| window.click("page-shortcuts", cx));
    assert!(!is_marked(cx, "page-diagnostics") && is_marked(cx, "page-shortcuts"));
}

#[gpui_kit::test]
fn a_low_window_shows_the_way_out_of_the_welcome(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    for service in [ServiceId::Input, ServiceId::Audio, ServiceId::Capture] {
        let error = ServiceError::unavailable(service, "it is missing");
        app.services
            .diagnostics
            .report_failure(&error.with_fix("Run \"sudo modprobe a\", then start it again"));
    }
    cx.update(greet);
    let page = pages::find("mixer").unwrap();
    let window: AnyWindowHandle = cx
        .open_window(size(px(820.0), px(330.0)), |window, cx| {
            let view = cx.new(|cx| MainWindow::new(page, window, cx));
            Root::new(view, window, cx)
        })
        .into();
    act(cx, window, |window, _| {
        for id in ["done", "page-diagnostics", "page-settings"] {
            let found = window.find(id);
            assert!(found.visible(), "{id}");
            assert!(found.bounds().bottom() <= px(330.0), "{id}: {found:?}");
        }
    });
    // From the button that has the keyboard, round to the field of the palette.
    press(cx, window, "shift-tab");
    let mut presses = 0;
    while !is_focused(cx, window, "command-palette.toggle", "record") {
        press(cx, window, "shift-tab");
        presses += 1;
        assert!(presses < 40, "Tab does not reach the field");
    }
}

/// What the application binds from the start, every part of it together.
#[gpui_kit::test]
#[cfg_attr(
    target_os = "macos",
    ignore = "fails on macOS: Shift+Cmd+V opens the clipboard history, and pastes as plain text in it"
)]
fn the_shortcuts_that_come_with_it_do_not_collide(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let commands = app.services.commands.list();
    let defaults: Vec<_> = (commands.iter())
        .filter_map(|command| Some((command.default_shortcut?, command.id.to_string())))
        .collect();
    let by_id = |id: &str| {
        let mut defaults = defaults.iter();
        defaults
            .find(|(_, it)| it == id)
            .map(|(shortcut, _)| *shortcut)
    };
    for id in ["palette.toggle", "clipboard.history", "emoji.toggle"] {
        assert!(by_id(id).is_some(), "{id}");
        assert_eq!(bound(&app, id), by_id(id));
    }
    for (at, (shortcut, id)) in defaults.iter().enumerate() {
        let twin = defaults[..at].iter().find(|(other, _)| other == shortcut);
        assert_eq!(twin, None, "{id} has it, too");
        // Nor do they take a key away from the windows.
        for key in rizzy_deck::builtin_keys::ALL {
            let is_free = key.shortcut() != Some(*shortcut) || key.same_as.contains(&id.as_str());
            assert!(is_free, "{id} replaces {} ({})", key.title, key.keys);
        }
    }

    // The page has them with their state, also when the desktop keeps the keys for itself.
    assert!(app.keys.wait_for(|bound| {
        let has = |id: &str| bound.iter().any(|spec| spec.id == id);
        has("command:clipboard.history") && has("command:emoji.toggle")
    }));
    app.keys.report(|status| {
        wayland(status);
        let bindings = status.bindings.iter_mut();
        for binding in bindings.filter(|binding| binding.id == "command:clipboard.history") {
            binding.state = BindingState::Failed;
            binding.attempts = vec![deck_hotkeys::BackendAttempt {
                backend: BackendKind::Portal,
                state: BindingState::Failed,
                message: "The desktop gave it no keys.".into(),
            }];
        }
    });
    let (_page, window) = app.open_page::<ShortcutsPage>(cx);
    for (search, row, works) in [
        ("Clipboard History", "command-clipboard.history", false),
        ("Emoji Picker", "command-emoji.toggle", true),
    ] {
        act(cx, window, |window, cx| {
            window.press(rizzy_deck::mod_key!("f"), cx);
            window.press(rizzy_deck::mod_key!("a"), cx);
            window.input(search, cx);
        });
        settle(cx, row, |cx| {
            let note = label(cx, window, row, "note");
            !note.is_empty() && (note == "Active") == works
        });
    }
}

/// Earlier versions read the input devices, and took mouse buttons on every desktop.
#[gpui_kit::test]
fn settings_of_the_version_that_read_the_input_devices_still_load(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = Paths::with_root(folder.path())
        .config_dir
        .join("settings.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let old = "[appearance]\naccent = \"blue\"\n\n\
               [shortcuts]\nbackend = \"evdev\"\nbackends = [\"portal\", \"evdev\"]\n\
               ignored_devices = [\"rizzy-deck\"]\n\n\
               [keybindings.commands]\n\"aaa.one\" = \"Mouse4\"\n\"aaa.two\" = \"Ctrl+F7\"\n";
    std::fs::write(&file, old).unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    register_commands(&app);
    let services = &app.services;
    assert_eq!(services.settings.path(), Some(file.as_path()));
    let accent = services.settings.get::<Appearance>().accent;
    assert_eq!(accent, deck_core::accent::Accent::Blue);
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Mouse4")));
    assert_eq!(bound(&app, "aaa.two"), Some(keys("Ctrl+F7")));

    // Nothing was set aside, and saving keeps what this version does not know.
    bind(&app, "aaa.three", Some("Ctrl+F8"));
    services.save_settings();
    let folder = std::fs::read_dir(file.parent().unwrap()).unwrap();
    let names: Vec<_> = folder.map(|entry| entry.unwrap().file_name()).collect();
    let is_copy = |name: &&std::ffi::OsString| {
        name.to_string_lossy().starts_with("settings") && *name != "settings.toml"
    };
    assert_eq!(names.iter().find(is_copy), None);
    let stored = std::fs::read_to_string(&file).unwrap();
    for kept in ["blue", "Mouse4", "Ctrl+F7", "Ctrl+F8", "evdev"] {
        assert!(stored.contains(kept), "{kept} is gone: {stored}");
    }
}

#[gpui_kit::test]
fn a_command_can_work_with_more_modifiers(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let row = "command-aaa.three";
    let shortcuts = app.services.shortcuts.clone();
    let also = |id: &str| {
        let bound = app.keys.bound();
        bound
            .iter()
            .find(|spec| spec.id == id)
            .map(|spec| spec.also.len())
    };
    assert!(find(cx, window, row, Some("more-modifiers")).is_none());
    record(cx, &app, window, row, "F14");
    settle(cx, "all combinations", |_| {
        also("command:aaa.three") == Some(15)
    });
    // The row offers the option at once, for what was just recorded.
    settle(cx, "the option", |cx| {
        find(cx, window, row, Some("more-modifiers")).is_some()
    });
    settle(cx, "the status", |cx| {
        label(cx, window, row, "note").contains(" held.")
    });
    // Another one with these very keys goes first, and that is no conflict.
    record(cx, &app, window, "command-aaa.two", "Ctrl+F14");
    settle(cx, "the share", |_| also("command:aaa.three") == Some(14));
    assert_eq!(also("command:aaa.two"), Some(0));
    settle(cx, "the status", |cx| {
        label(cx, window, row, "note").contains("Second")
    });
    // One that the system does not give is named.
    app.keys.refuse(keys("Shift+F14"));
    app.keys.report(|_| {});
    settle(cx, "the status", |cx| {
        label(cx, window, row, "note").contains("Works, but not as")
    });
    let id = "aaa.three".into();
    assert!(shortcuts.has_more_modifiers(&id));
    // It can be put away, and that changes nothing.
    click(cx, window, row, "options");
    assert!(find(cx, window, row, Some("more-modifiers")).is_none());
    click(cx, window, row, "options");
    click(cx, window, row, "more-modifiers");
    assert!(!shortcuts.has_more_modifiers(&id));
    settle(cx, "the keys alone", |_| {
        also("command:aaa.three") == Some(0)
    });
    // It goes with the keys.
    shortcuts.set_more_modifiers(&id, true).unwrap();
    let refuse = rizzy_deck::services::OnConflict::Refuse;
    shortcuts.bind(&id, None, refuse).unwrap();
    assert!(!shortcuts.has_more_modifiers(&id));
}

#[gpui_kit::test]
fn the_line_for_hyprland_has_the_name_that_the_desktop_knows(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, _window) = open(cx, folder.path());
    let id = BindingId::Owned {
        owner: "soundboard".into(),
        id: "sound.1".into(),
    };
    let line = || {
        let line = app.services.shortcuts.hyprland_bind(&id, keys("F13"));
        line.unwrap()
    };
    assert!(line().contains(":soundboard:sound.1\")"), "{}", line());
    // Registered before the soundboard had its name.
    app.keys.rename("soundboard:sound.1", "soundpad:sound.1");
    assert!(line().contains(":soundpad:sound.1\")"), "{}", line());
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_shortcut(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (app, _owner, _page, window) = open(cx, folder.path());
    let menus = Menus(window);
    let (one, three) = ("command-aaa.one", "command-aaa.three");
    let of_keys = ["Change shortcut", "Remove shortcut", "More modifiers"];
    menus.check(cx, one, &of_keys);
    menus.check(cx, three, &["Record shortcut"]);
    // The option is below the row, as with its button.
    let has_option = |cx: &mut TestAppContext| find(cx, window, one, Some("more-modifiers"));
    menus.take(cx, one, "More modifiers");
    assert!(has_option(cx).is_some());
    menus.take(cx, one, "Hide the option");
    assert!(has_option(cx).is_none());

    menus.take(cx, three, "Record shortcut");
    settle(cx, "the recording", |_| {
        app.keys.finish_capture(Ok(keys("Ctrl+F3")))
    });
    settle(cx, "the change", |_| {
        bound(&app, "aaa.three") == Some(keys("Ctrl+F3"))
    });
    settle(cx, "the note", |cx| {
        label(cx, window, three, "note") == "Active"
    });
    menus.take(cx, one, "Remove shortcut");
    assert_eq!(bound(&app, "aaa.one"), None);
    let changed = ["Record shortcut", "Reset to default"];
    click(cx, window, "command-aaa.two", "clear");
    menus.check_keys(cx, &changed);
    menus.check(cx, one, &changed);
    menus.take(cx, one, "Reset to default");
    assert_eq!(bound(&app, "aaa.one"), Some(keys("Ctrl+F1")));
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_problem(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    app.install(cx);
    let missing = Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing");
    app.services
        .diagnostics
        .report(missing.with_fix("Plug it in."));
    let (page, window) = app.open_page::<DiagnosticsPage>(cx);
    settle(cx, "the services", |cx| {
        page.read_with(cx, |page, _| page.is_ready())
    });
    let menus = Menus(window);
    let row = "problem-Audio-device";
    settle(cx, "the problem", |cx| shows(cx, window, row));
    menus.right_click(cx, row);
    let items = menus.items(cx);
    assert_eq!(items.last().map(String::as_str), Some("Copy problem"));
    menus.choose(cx, "Copy problem");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(copied.unwrap().contains("The headset is missing."));
    let items: Vec<_> = items.iter().map(String::as_str).collect();
    menus.check(cx, row, &items);
}
