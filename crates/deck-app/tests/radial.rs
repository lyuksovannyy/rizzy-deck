//! Radial menus: the service over a pretended mouse, the overlay and the editor.

use deck_core::command::{Command, Invocation};
use deck_core::flume::Receiver;
use deck_core::keys::Key;
use deck_core::serde_json::json;
use deck_core::shortcut::{Shortcut, Trigger};
use deck_radial::capture::{CaptureError, LostReason, PointerEvent};
use deck_radial::{
    Activation, CaptureMode, CloseReason, Located, MenuId, OpenAt, Point, RadialItem, RadialMenu,
    RadialPage, RadialSettings, Rect, Screen, SessionEvent,
};
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::radial::{OpenMenu, RadialNews};
use rizzy_deck::services::{Request, ServiceError, ServiceId};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(20);
/// Longer than a menu has to be held to pick something.
const HOLD: Duration = Duration::from_millis(130);

fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn invoked(app: &Headless) -> Vec<Invocation> {
    let requests = app.requests.try_iter();
    requests
        .filter_map(|request| match request {
            Request::Invoke(invocation) => Some(invocation),
            _ => None,
        })
        .collect()
}

/// Two pages: "one" above and "two" below on the first, "three" above on the second.
fn add_menu(app: &Headless, activation: Activation) -> MenuId {
    for id in ["test.one", "test.two", "test.three"] {
        let handler = Arc::new(|_: &Invocation| Ok(()));
        app.services
            .commands
            .register(Command::new(id, id), handler);
    }
    let item = |name: &str| RadialItem::new(name, Invocation::new(format!("test.{name}")));
    let mut menu = RadialMenu::new("Main");
    menu.shortcut = Some("Ctrl+Alt+R".parse::<Shortcut>().unwrap());
    menu.activation = activation;
    let first = menu.initial_page.clone();
    let second = RadialPage::new("More");
    let store = app.services.radial.store().unwrap();
    store
        .edit(|library| {
            let id = library.add_menu(menu)?;
            let second = library.add_page(&id, second, None)?;
            library.add_item(&first, Some(0), item("one"))?;
            library.add_item(&first, Some(4), item("two"))?;
            library.add_item(&first, Some(2), item("missing"))?;
            library.add_item(&second, Some(0), item("three"))?;
            Ok(id)
        })
        .unwrap()
}

fn start(folder: &std::path::Path, activation: Activation) -> (Headless, MenuId, String) {
    let app = Headless::start(folder).unwrap();
    let menu = add_menu(&app, activation);
    let binding = format!("radial:{menu}");
    let has = |bound: &[deck_hotkeys::HotkeySpec]| bound.iter().any(|spec| spec.id == binding);
    assert!(app.keys.wait_for(has));
    soon("opening the capture", || app.radial.pointer().is_some());
    (app, menu, binding)
}

fn opened(news: &Receiver<RadialNews>) -> OpenMenu {
    match news.recv_timeout(PATIENCE) {
        Ok(RadialNews::Opened(opened)) => *opened,
        other => panic!("{other:?} instead of a menu"),
    }
}

fn next(news: &Receiver<RadialNews>) -> RadialNews {
    news.recv_timeout(PATIENCE).unwrap()
}

#[test]
fn holding_the_shortcut_opens_turns_and_picks() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _, binding) = start(folder.path(), Activation::Hold);
    let hand = app.radial.pointer().unwrap();
    let screen = Screen {
        name: "DP-1".into(),
        bounds: Rect::new(0.0, 0.0, 1920.0, 1080.0),
    };
    let at = Located {
        pointer: Point::new(300.0, 200.0),
        screen: Some(screen.clone()),
    };
    app.radial.put_pointer(Some(at));
    let news = app.services.radial.news();

    app.keys.press(&binding);
    let menu = opened(&news);
    assert!(hand.is_captured());
    assert!(!menu.needs_pointer);
    assert_eq!((menu.page, menu.highlighted), (0, None));
    assert_eq!(menu.placement.center, Some(Point::new(300.0, 200.0)));
    assert_eq!(menu.placement.screen, Some(screen));
    // Its command does not exist.
    let slots = &menu.menu.pages[0].slots;
    assert!(!slots.get(2).unwrap().enabled && slots.get(0).unwrap().enabled);

    hand.send(PointerEvent::Moved(Point::new(0.0, 90.0)));
    assert_eq!(next(&news), RadialNews::Highlight(Some(4)));
    hand.send(PointerEvent::Scrolled { dx: 0.0, dy: 1.0 });
    let page = RadialNews::Page {
        index: 1,
        direction: 1,
    };
    assert_eq!(next(&news), page);
    assert_eq!(next(&news), RadialNews::Highlight(None));
    hand.send(PointerEvent::Moved(Point::new(0.0, -200.0)));
    assert_eq!(next(&news), RadialNews::Highlight(Some(0)));
    std::thread::sleep(HOLD);
    app.keys.release(&binding);
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Picked));
    assert!(!hand.is_captured());
    assert_eq!(invoked(&app), [Invocation::new("test.three")]);
}

#[test]
fn commands_open_turn_and_close() {
    let folder = tempfile::tempdir().unwrap();
    let (app, id, _) = start(folder.path(), Activation::Hold);
    let commands = &app.services.commands;
    let news = app.services.radial.news();
    let run = |command: &str, args| commands.invoke(&Invocation::with_args(command, args));

    run("radial.open", json!({ "menu": "main", "page": "more" })).unwrap();
    let menu = opened(&news);
    // Nobody holds a key, so it waits for a click.
    assert_eq!(menu.menu.activation, Activation::Tap);
    assert_eq!((menu.page, &menu.menu.id), (1, &id));
    // The desktop did not say where the pointer is.
    assert_eq!(menu.placement, Default::default());
    commands
        .invoke(&Invocation::new("radial.previous_page"))
        .unwrap();
    assert!(matches!(next(&news), RadialNews::Page { index: 0, .. }));
    commands.invoke(&Invocation::new("radial.cancel")).unwrap();
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Cancelled));

    let own = format!("radial.open.{id}");
    soon("the command of the menu", || commands.get(&own).is_some());
    commands.invoke(&Invocation::new(own.as_str())).unwrap();
    assert_eq!(opened(&news).page, 0);
    // Escape goes to the focused application, and we hear it as well.
    app.keys.raw(Trigger::Key(Key::Escape), true);
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Cancelled));
    assert!(!app.radial.pointer().unwrap().is_captured());

    let error = run("radial.open", json!({ "menu": "other" })).unwrap_err();
    assert!(error.to_string().contains("\"other\""), "{error}");
    assert!(run("radial.open", json!({ "page": "other" })).is_err());
    assert!(run("radial.open", json!({ "menus": "Main" })).is_err());

    let store = app.services.radial.store().unwrap();
    store.edit(|library| library.remove_menu(&id)).unwrap();
    soon("removing the command", || commands.get(&own).is_none());
    assert!(run("radial.open", json!(null)).is_err());
}

#[test]
fn a_captured_mouse_always_comes_back() {
    let folder = tempfile::tempdir().unwrap();
    let (app, id, binding) = start(folder.path(), Activation::Hold);
    let hand = app.radial.pointer().unwrap();
    let news = app.services.radial.news();

    // Taken away by the watchdog.
    app.keys.press(&binding);
    opened(&news);
    hand.lose(LostReason::Watchdog);
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::CaptureLost));
    app.keys.release(&binding);

    // The shortcut disappears while it is held: the hotkeys report that as a release.
    app.keys.press(&binding);
    opened(&news);
    assert!(hand.is_captured());
    app.services
        .settings
        .update::<RadialSettings>(|radial| radial.enabled = false)
        .unwrap();
    assert!(matches!(next(&news), RadialNews::Closed(_)));
    soon("letting go", || !hand.is_captured());
    app.services
        .settings
        .update::<RadialSettings>(|radial| radial.enabled = true)
        .unwrap();
    soon("a new capture", || app.radial.options().len() == 2);

    // Quitting while a menu is open.
    let hand = app.radial.pointer().unwrap();
    app.services.radial.open(&id, None).unwrap();
    opened(&news);
    assert!(hand.is_captured());
    assert!(app.services.shutdown().iter().all(|step| step.in_time));
    assert!(!hand.is_captured());
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Cancelled));
    assert_eq!(
        app.services.radial.open(&id, None),
        Err(ServiceError::Stopped(ServiceId::Radial))
    );
}

#[test]
fn without_a_capture_the_overlay_reports_the_pointer() {
    let folder = tempfile::tempdir().unwrap();
    let (app, id, _) = start(folder.path(), Activation::Tap);
    let hand = app.radial.pointer().unwrap();
    hand.fail_with(Some(CaptureError::NoMouse(Vec::new())));
    let news = app.services.radial.news();
    app.services.radial.open(&id, None).unwrap();
    let menu = opened(&news);
    assert!(menu.needs_pointer);
    let problems = app.services.diagnostics.of(ServiceId::Radial);
    assert_eq!(problems.len(), 1);
    assert!(problems[0].problem.contains("mouse"), "{problems:?}");

    let radial = &app.services.radial;
    radial.report(
        menu.session,
        SessionEvent::PointerAt(Point::new(0.0, -10.0)),
    );
    radial.report(
        menu.session,
        SessionEvent::PointerAt(Point::new(0.0, -90.0)),
    );
    // From an overlay that is on its way out.
    radial.report(menu.session - 1, SessionEvent::Escape);
    assert_eq!(next(&news), RadialNews::Highlight(Some(0)));
    std::thread::sleep(HOLD);
    let left = deck_core::keys::MouseButton::Left;
    radial.report(menu.session, SessionEvent::ButtonPressed(left));
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Picked));
    assert_eq!(invoked(&app), [Invocation::new("test.one")]);

    // Works again, and says so.
    hand.fail_with(None);
    app.services.radial.open(&id, None).unwrap();
    assert!(!opened(&news).needs_pointer);
    assert_eq!(app.services.diagnostics.of(ServiceId::Radial), []);
}

#[test]
fn settings_apply_to_the_next_menu() {
    let folder = tempfile::tempdir().unwrap();
    let (app, id, _) = start(folder.path(), Activation::Tap);
    let news = app.services.radial.news();
    let pointer = |x| Located::new(Point::new(x, 50.0));
    app.radial.put_pointer(Some(pointer(10.0)));
    let set = |change: &dyn Fn(&mut RadialSettings)| {
        app.services
            .settings
            .update::<RadialSettings>(change)
            .unwrap();
    };
    let open = || {
        app.services.radial.open(&id, None).unwrap();
        let menu = opened(&news);
        app.services.radial.cancel().unwrap();
        next(&news);
        menu
    };
    assert_eq!(open().placement.center, Some(Point::new(10.0, 50.0)));
    app.radial.put_pointer(Some(pointer(20.0)));
    set(&|radial| {
        radial.open_at = OpenAt::LastPosition;
        radial.size = 2.0;
        radial.capture = CaptureMode::Off;
    });
    soon("a new capture", || {
        let options = app.radial.options();
        options.last().map(|options| options.mode) == Some(CaptureMode::Off)
    });
    let menu = open();
    assert_eq!(menu.placement.center, Some(Point::new(10.0, 50.0)));
    assert_eq!(menu.menu.appearance.radius, 264.0);

    // A menu can have a place of its own.
    let store = app.services.radial.store().unwrap();
    store
        .edit(|library| {
            library.menu_mut(&id)?.open_at = Some(OpenAt::ScreenCenter);
            Ok(())
        })
        .unwrap();
    assert_eq!(open().placement.center, None);
}

#[test]
fn a_damaged_library_is_reported_and_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let file = app.services.paths.data_dir.join("radial/menus.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{ \"menus\": 7 }").unwrap();
    let backends = app.backends();
    app.run(backends).unwrap();
    assert!(app.services.radial.store().is_err());
    assert_eq!(app.services.radial.library().menus, []);
    assert_eq!(app.services.diagnostics.of(ServiceId::Radial).len(), 1);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "{ \"menus\": 7 }");
}
