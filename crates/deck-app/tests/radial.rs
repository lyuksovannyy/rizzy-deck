//! Radial menus: the service over a pretended mouse, the overlay and the editor.

#[path = "support/menu.rs"]
mod menu;

use deck_core::command::{Command, Invocation};
use deck_core::flume::Receiver;
use deck_core::keys::Key;
use deck_core::serde_json::json;
use deck_core::settings::Appearance as Looks;
use deck_core::shortcut::{Shortcut, Trigger};
use deck_radial::capture::fake::FakePointer;
use deck_radial::capture::{CaptureError, LostReason, PointerEvent};
use deck_radial::cursor::Shape;
use deck_radial::{
    Activation, CaptureMode, CloseReason, Located, MenuId, OpenAt, Point, RadialItem, RadialMenu,
    RadialPage, RadialSettings, Rect, Screen, SessionEvent,
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::slider::{SliderEvent, SliderValue};
use gpui_kit::test::{ClickOptions, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext, Window};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::radial::overlay::OverlayView;
use rizzy_deck::pages::radial::{Panel, RadialPage as Editor};
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::radial::{OpenMenu, RadialNews, start_picked};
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
    requests.filter_map(picked).collect()
}

/// What was picked from a menu, if that is what is asked for.
fn picked(request: Request) -> Option<Invocation> {
    match request {
        Request::Picked(invocation, _) => Some(invocation),
        _ => None,
    }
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

/// The next of the news, except that the pointer moved.
fn next(news: &Receiver<RadialNews>) -> RadialNews {
    loop {
        match news.recv_timeout(PATIENCE).unwrap() {
            RadialNews::Moved => {}
            other => return other,
        }
    }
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
    assert_eq!((menu.page, menu.aimed.highlighted), (0, None));
    assert!(menu.shows_cursor);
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
    // The same slot has an item on the other page, and stays highlighted.
    for (index, direction) in [(0, -1), (1, 1)] {
        let dy = f64::from(direction);
        hand.send(PointerEvent::Scrolled { dx: 0.0, dy });
        assert_eq!(next(&news), RadialNews::Page { index, direction });
        assert_eq!(next(&news), RadialNews::Highlight(Some(0)));
    }
    std::thread::sleep(HOLD);
    app.keys.release(&binding);
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Picked));
    soon("letting go", || !hand.is_captured());
    assert_eq!(invoked(&app), [Invocation::new("test.three")]);
}

/// Taking the mouse can take longer than a press or a flick.
#[test]
fn a_slow_capture_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let (app, _, binding) = start(folder.path(), Activation::Hold);
    let hand = app.radial.pointer().unwrap();
    hand.delay(Duration::from_millis(250));

    // Brushed over the keys while the hand was moving.
    let mut rounds = 0;
    loop {
        rounds += 1;
        let pressed = Instant::now();
        app.keys.press(&binding);
        std::thread::sleep(Duration::from_millis(15));
        hand.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
        std::thread::sleep(Duration::from_millis(15));
        app.keys.release(&binding);
        // A computer with much to do sleeps longer than it was asked to, and then this was no brush.
        let is_brush = pressed.elapsed() < Duration::from_millis(80);
        soon("the end of the first", || hand.counts() == (rounds, rounds));
        let invoked = invoked(&app);
        if is_brush {
            assert_eq!(invoked, []);
            break;
        }
        assert!(rounds < 20, "the computer is too slow for this");
    }

    // A flick, over before the mouse was taken.
    app.keys.press(&binding);
    std::thread::sleep(Duration::from_millis(20));
    hand.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
    std::thread::sleep(HOLD);
    app.keys.release(&binding);
    let rounds = rounds + 1;
    soon("the end of the second", || {
        hand.counts() == (rounds, rounds)
    });
    let request = app.requests.recv_timeout(PATIENCE).unwrap();
    assert_eq!(picked(request), Some(Invocation::new("test.one")));
}

/// Giving the mouse back takes the kernel a second on a busy computer. The action does not wait for it,
/// however it is picked, and the ring goes at once as well.
#[test]
fn a_picked_action_does_not_wait_for_the_mouse() {
    const SLOW: Duration = Duration::from_millis(1500);
    const AT_ONCE: Duration = Duration::from_millis(500);
    let press = |hand: &FakePointer| {
        hand.send(PointerEvent::Button {
            button: deck_core::keys::MouseButton::Left,
            pressed: true,
        });
    };
    for (activation, clicks, slot) in [
        (Activation::Hold, false, Some("test.one")),
        (Activation::Hold, true, Some("test.one")),
        (Activation::Tap, true, Some("test.one")),
        (Activation::Hold, false, None),
        (Activation::Tap, true, None),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let (app, id, binding) = start(folder.path(), activation);
        let store = app.services.radial.store().unwrap();
        let center = Invocation::new("test.two");
        store
            .edit(|library| {
                let menu = library.menus.iter_mut().find(|menu| menu.id == id);
                menu.unwrap().center = Some(center.clone());
                Ok(())
            })
            .unwrap();
        let hand = app.radial.pointer().unwrap();
        let news = app.services.radial.news();
        app.keys.press(&binding);
        opened(&news);
        if slot.is_some() {
            hand.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
            assert_eq!(next(&news), RadialNews::Highlight(Some(0)));
        }
        std::thread::sleep(HOLD);
        hand.end_delay(SLOW);
        let start = Instant::now();
        match clicks {
            true => press(&hand),
            false => app.keys.release(&binding),
        }
        let request = app.requests.recv_timeout(PATIENCE).unwrap();
        let took = start.elapsed();
        assert!(
            took < AT_ONCE,
            "{activation:?}, {clicks}, {slot:?}: {took:?}"
        );
        let expected = slot.map_or(center, Invocation::new);
        assert_eq!(picked(request), Some(expected));
        assert_eq!(next(&news), RadialNews::Closed(CloseReason::Picked));
        let took = start.elapsed();
        assert!(took < AT_ONCE, "the ring went after {took:?}");
        // And the mouse comes back all the same.
        soon("letting go", || !hand.is_captured());
    }
}

/// Only a macro that presses keys waits for the modifiers of the shortcut, and only as long as they are
/// held.
#[test]
fn a_macro_with_keys_waits_for_the_modifiers_and_nothing_else_does() {
    use deck_macros::Action;

    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let services = &app.services;
    let (ran, runs) = deck_core::flume::unbounded();
    let handler = Arc::new(move |_: &Invocation| {
        ran.send(()).unwrap();
        Ok(())
    });
    let command = Command::new("test.mark", "Mark");
    services.commands.register(command, handler);
    let mark = Invocation::new("test.mark");
    let save = |name: &str, press: Vec<Action>| {
        let mut makro = deck_macros::Macro::new(name);
        makro.press = press;
        let id = makro.id.to_string();
        services.macros.save(makro).unwrap();
        id
    };
    let quiet = save("Quiet", vec![Action::InvokeCommand(mark.clone())]);
    let scroll = Action::Scroll { dx: 0.0, dy: 1.0 };
    let keys = Action::IfFocused {
        apps: vec!["nobody".to_owned()],
        then: vec![scroll],
        otherwise: Vec::new(),
    };
    let typing = save("Typing", vec![Action::InvokeCommand(mark.clone()), keys]);
    let by_id = |id: &str| Invocation::with_args("macros.run", json!({ "id": id }));

    *app.held.lock().unwrap() = Some(deck_core::keys::Modifiers::CTRL);
    let at_once = Duration::from_millis(500);
    for invocation in [mark, by_id(&quiet)] {
        start_picked(services, invocation, Instant::now());
        assert_eq!(runs.recv_timeout(at_once), Ok(()));
    }
    let own = Invocation::new(format!("macros.run.{typing}"));
    soon("the command of the macro", || {
        services.commands.get(own.command.as_str()).is_some()
    });
    for invocation in [own, by_id(&typing)] {
        *app.held.lock().unwrap() = Some(deck_core::keys::Modifiers::CTRL);
        let start = Instant::now();
        start_picked(services, invocation, start);
        assert!(start.elapsed() < at_once, "the main thread waited");
        assert!(runs.recv_timeout(Duration::from_millis(200)).is_err());
        *app.held.lock().unwrap() = Some(deck_core::keys::Modifiers::NONE);
        assert_eq!(runs.recv_timeout(at_once), Ok(()));
    }
}

/// The main thread hangs while somebody turns the pointer in circles.
#[test]
fn the_end_of_a_menu_is_never_lost() {
    let folder = tempfile::tempdir().unwrap();
    let (app, id, _) = start(folder.path(), Activation::Tap);
    let hand = app.radial.pointer().unwrap();
    let news = app.services.radial.news();
    app.services.radial.open(&id, None).unwrap();
    opened(&news);
    for turn in 0..2000 {
        let y = if turn % 2 == 0 { -90.0 } else { 180.0 };
        hand.send(PointerEvent::Moved(Point::new(0.0, y)));
        hand.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
    }
    app.services.radial.cancel().unwrap();
    soon("letting go", || !hand.is_captured());
    let all: Vec<_> = news.try_iter().collect();
    assert!(all.len() > 1000, "{}", all.len());
    let last = RadialNews::Closed(CloseReason::Cancelled);
    assert_eq!(all.last(), Some(&last));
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
    assert_eq!(next(&news), RadialNews::Highlight(None));
    commands.invoke(&Invocation::new("radial.cancel")).unwrap();
    assert_eq!(next(&news), RadialNews::Closed(CloseReason::Cancelled));

    let own = format!("radial.open.{id}");
    soon("the command of the menu", || commands.get(&own).is_some());
    commands.invoke(&Invocation::new(own.as_str())).unwrap();
    assert_eq!(opened(&news).page, 0);
    // Escape goes to the focused application, and we hear it as well.
    // Listening starts a moment after the menu opened.
    soon("closing with Escape", || {
        app.keys.raw(Trigger::Key(Key::Escape), true);
        match news.recv_timeout(Duration::from_millis(20)) {
            Ok(news) => news == RadialNews::Closed(CloseReason::Cancelled),
            Err(_) => false,
        }
    });
    soon("letting go", || {
        !app.radial.pointer().unwrap().is_captured()
    });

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

// The editor.

/// The editor in the main window.
struct Hand<'a> {
    app: &'a Headless,
    cx: &'a mut TestAppContext,
    page: Entity<Editor>,
    window: AnyWindowHandle,
}

impl<'a> Hand<'a> {
    /// Without motion: a test sees where everything ends up.
    fn new(app: &'a Headless, cx: &'a mut TestAppContext) -> Self {
        let update = app.services.settings.update::<Looks>(|look| {
            look.reduce_motion = true;
        });
        update.unwrap();
        Self::moving(app, cx)
    }

    fn moving(app: &'a Headless, cx: &'a mut TestAppContext) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<Editor>(cx);
        let mut hand = Self {
            app,
            cx,
            page,
            window,
        };
        hand.act(|_, _| {});
        hand
    }

    fn act<T>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = self
            .cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let result = act(window, cx);
                window.render_frame(cx);
                result
            })
            .unwrap();
        self.cx.run_until_parked();
        result
    }

    fn resize(&mut self, width: f32, height: f32) {
        let size = gpui_kit::size(gpui_kit::px(width), gpui_kit::px(height));
        self.cx.simulate_window_resize(self.window, size);
        self.act(|_, _| {});
    }

    /// Clicks twice at the same place of the window, wherever the first click moves the target.
    fn double_click_in_place(&mut self, id: impl Into<gpui_kit::ElementId>) {
        self.act(|window, cx| {
            let at = window.find(id).bounds().center();
            let offset = at - window.find("radial").bounds().origin;
            let options = ClickOptions::new().with_offset(offset).with_count(2);
            window.click_with_options("radial", options, cx);
        });
    }

    /// Whether all of it is inside of what scrolls it.
    fn is_inside(&mut self, id: impl Into<gpui_kit::ElementId>, of: &'static str) -> bool {
        self.act(|window, _| {
            let (inner, outer) = (window.find(id).bounds(), window.find(of).bounds());
            inner.top() >= outer.top() && inner.bottom() <= outer.bottom()
        })
    }

    /// The whole page, where everything is below the ring.
    fn scroll_page(&mut self, by: f32) {
        let by = gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(by));
        self.act(|window, cx| window.scroll("stage", gpui_kit::ScrollDelta::Pixels(by), cx));
    }

    fn click(&mut self, id: &'static str) {
        self.act(|window, cx| window.click(id, cx));
    }

    /// To the end of the settings of the menu, which are longer than the window.
    fn scroll_down(&mut self) {
        let far = gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(-2000.0));
        self.act(|window, cx| {
            window.scroll("menu-settings", gpui_kit::ScrollDelta::Pixels(far), cx)
        });
    }

    fn click_nth(&mut self, id: &'static str, index: usize) {
        self.act(|window, cx| window.click((id, index), cx));
    }

    fn drag(&mut self, from: (&'static str, usize), to: (&'static str, usize)) {
        self.act(|window, cx| window.drag_to(from, to, cx));
    }

    fn press(&mut self, key: &str) {
        self.act(|window, cx| window.press(key, cx));
    }

    /// At this many default radii of the ring to the right of its center, and below it.
    fn click_ring(&mut self, x: f32, y: f32) {
        self.act(|window, cx| {
            let ring = window.find("ring").bounds();
            let radius = deck_radial::Appearance::default().radius as f32;
            let place = |along: f32| gpui_kit::px(along * radius);
            let offset = gpui_kit::point(
                ring.size.width / 2.0 + place(x),
                ring.size.height / 2.0 + place(y),
            );
            window.click_at("ring", offset, cx);
        });
    }

    /// Takes an entry of the menu of the page that is shown. The first is already on it, and disabled ones do not count.
    fn page_menu(&mut self, entry: usize) {
        self.click("page-menu");
        for _ in 0..entry {
            self.press("down");
        }
        self.press("enter");
    }

    fn selected(&mut self) -> (Option<usize>, Option<String>) {
        self.see(|editor| (editor.slot(), editor.item().map(|item| item.label.clone())))
    }

    /// Replaces what is in a field, and leaves it.
    fn write(&mut self, field: &'static str, text: &str) {
        self.act(|window, cx| {
            window.click(field, cx);
            window.press(mod_key!("a"), cx);
            window.input(text, cx);
            window.press("enter", cx);
        });
    }

    fn has(&mut self, id: impl Into<gpui_kit::ElementId>) -> bool {
        self.act(|window, _| window.try_find(id).is_some())
    }

    fn is_focused(&mut self, id: impl Into<gpui_kit::ElementId>) -> bool {
        self.act(|window, _| window.find(id).focused() == Some(true))
    }

    /// The button at the side of the mouse.
    fn mouse_back(&mut self, over: impl Into<gpui_kit::ElementId>) {
        let button = gpui_kit::MouseButton::Navigate(gpui_kit::NavigationDirection::Back);
        let options = ClickOptions::new().with_button(button);
        self.act(|window, cx| window.click_with_options(over, options, cx));
    }

    /// The list is shown, with this menu selected, in sight and with the keyboard.
    fn is_listed(&mut self, index: usize) -> bool {
        let is_open = self.see(|editor| editor.is_menu_open());
        let row = self.act(|window, _| {
            let list = window.find("menus").bounds();
            let row = window.find(("menu", index));
            let (top, bottom) = (row.bounds().top(), row.bounds().bottom());
            let is_in_sight = top >= list.top() && bottom <= list.bottom();
            (row.selected(), row.focused(), is_in_sight)
        });
        !is_open && row == (Some(true), Some(true), true)
    }

    fn see<T>(&mut self, look: impl FnOnce(&Editor) -> T) -> T {
        self.page.read_with(self.cx, |page, _| look(page))
    }

    /// The labels on the page that is shown, as they are saved.
    fn labels(&mut self) -> Vec<Option<String>> {
        let page = self.see(|editor| editor.page().unwrap().id.clone());
        let library = self.app.services.radial.library();
        let page = (library.menus.iter()).find_map(|menu| menu.page(&page));
        let slots = page.unwrap().slots.iter();
        slots
            .map(|item| item.map(|item| item.label.clone()))
            .collect()
    }

    fn menu(&mut self) -> RadialMenu {
        let id = self.see(|editor| editor.menu().unwrap().id.clone());
        self.app
            .services
            .radial
            .library()
            .menu(&id)
            .unwrap()
            .clone()
    }
}

fn is_open(cx: &mut TestAppContext) -> bool {
    overlay_state(cx).is_some()
}

fn overlay_state(cx: &mut TestAppContext) -> Option<(usize, Option<usize>)> {
    let overlay = (cx.windows().into_iter()).find_map(|window| window.downcast::<OverlayView>())?;
    overlay.read_with(cx, |view, _| view.state()).ok()
}

#[gpui_kit::test]
fn the_first_menu_is_ready_to_be_changed(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::new(&app, cx);
    assert!(hand.see(|editor| editor.menu().is_none()));

    hand.click("starter");
    let menu = hand.menu();
    let commands = &app.services.commands;
    let items: Vec<_> = menu
        .pages
        .iter()
        .flat_map(|page| page.slots.items())
        .collect();
    assert!(items.len() >= 4);
    for (_, item) in items {
        let command = commands.get(item.action.command.as_str());
        assert!(command.is_some(), "{}", item.action.command);
        assert!(item.icon.is_some(), "{}", item.label);
    }

    // Another one, which starts empty, and asks for its name.
    assert!(hand.see(|editor| editor.is_menu_open()));
    hand.click("menu-back");
    hand.click("add-menu");
    assert!(hand.see(|editor| editor.is_menu_open()));
    assert_eq!(hand.menu().name, "New menu");
    hand.act(|window, cx| {
        window.input("Sounds", cx);
        window.press("enter", cx);
    });
    assert_eq!(hand.menu().name, "Sounds");
    hand.scroll_down();
    hand.click("copy-menu");
    assert_eq!(hand.menu().name, "Sounds copy");
    hand.click("menu-back");
    assert!(hand.is_listed(2));
    hand.click_nth("menu", 0);
    assert_eq!(hand.menu().id, menu.id);

    // Deleting asks first.
    hand.scroll_down();
    hand.click("delete-menu");
    assert!(hand.act(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(app.services.radial.library().menus.len(), 3);
    hand.click("ok");
    settle(hand.cx, "deleting", |_| {
        app.services.radial.library().menus.len() == 2
    });
    assert_eq!(hand.menu().name, "Sounds");
    // The list has what took its place.
    assert!(hand.is_listed(0));
}

/// Three menus: "Main" and two empty ones.
fn add_menus(app: &Headless) -> Vec<MenuId> {
    let first = add_menu(app, Activation::Hold);
    let store = app.services.radial.store().unwrap();
    let mut ids = vec![first];
    for name in ["Second", "Third"] {
        let added = store.edit(|library| library.add_menu(RadialMenu::new(name)));
        ids.push(added.unwrap());
    }
    ids
}

#[gpui_kit::test]
fn a_menu_opens_in_place_of_the_list_and_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let ids = add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    let shown = |hand: &mut Hand| hand.see(|editor| editor.menu().unwrap().id.clone());
    assert!(hand.has("menus") && !hand.has("menu-settings"));
    assert_eq!(shown(&mut hand), ids[0]);

    let column = hand.act(|window, _| window.find("menus").bounds());
    hand.click_nth("menu", 1);
    assert_eq!(shown(&mut hand), ids[1]);
    assert!(!hand.has("menus") && hand.has("Name"));
    let settings = hand.act(|window, _| window.find("menu-settings").bounds());
    assert_eq!(
        (settings.left(), settings.size.width),
        (column.left(), column.size.width)
    );
    // The first page is the only one to begin with, so there is nothing to choose.
    assert!(!hand.has("start") && !hand.has("paging"));

    hand.click("menu-back");
    assert!(hand.is_listed(1));
    assert_eq!(shown(&mut hand), ids[1]);

    // Through the list, with the ring following, and in again.
    hand.press("down");
    assert!(hand.is_listed(2));
    assert_eq!(shown(&mut hand), ids[2]);
    hand.press("down");
    assert!(hand.is_listed(0));
    hand.press("up");
    hand.press("up");
    assert!(hand.is_listed(1));
    hand.press("enter");
    assert!(hand.see(|editor| editor.is_menu_open()));
    // Tab goes on with the first control.
    hand.press("tab");
    assert!(hand.is_focused("menu-back"));
    hand.press("escape");
    assert!(hand.is_listed(1));

    // Escape and the side button leave a field first.
    for by_mouse in [false, true] {
        hand.click_nth("menu", 1);
        let name = if by_mouse { "Third one" } else { "Second one" };
        hand.act(|window, cx| {
            window.click("Name", cx);
            window.press(mod_key!("a"), cx);
            window.input(name, cx);
        });
        for is_open in [true, false] {
            if by_mouse {
                hand.mouse_back("menu-settings");
            } else {
                hand.press("escape");
            }
            assert_eq!(hand.see(|editor| editor.is_menu_open()), is_open);
            assert_eq!(hand.menu().name, name);
        }
        assert!(hand.is_listed(1));
    }
    // From the ring as well.
    hand.click_nth("menu", 1);
    hand.mouse_back("ring");
    assert!(hand.is_listed(1));
}

#[gpui_kit::test]
fn the_list_scrolls_to_the_menu_that_was_open(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let store = app.services.radial.store().unwrap();
    for number in 0..40 {
        let menu = RadialMenu::new(format!("Menu {number}"));
        store.edit(|library| library.add_menu(menu)).unwrap();
    }
    let mut hand = Hand::new(&app, cx);
    hand.click("add-menu");
    hand.press("escape");
    hand.press("escape");
    assert!(hand.is_listed(40));
    hand.press("home");
    assert!(hand.is_listed(0));
    hand.press("up");
    assert!(hand.is_listed(40));
}

#[gpui_kit::test]
fn the_panel_is_only_there_for_a_slot(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    let middle = |hand: &mut Hand| {
        hand.act(|window, _| {
            let (ring, stage) = (window.find("ring").bounds(), window.find("stage").bounds());
            let off = ring.center().x - stage.center().x;
            assert!(off.abs() <= gpui_kit::px(1.0), "{off:?}");
            (ring.size, stage.size.width)
        })
    };
    hand.click_nth("menu", 0);
    assert!(!hand.has("panel"));
    let (ring, wide) = middle(&mut hand);

    hand.click_nth("slot", 0);
    assert!(hand.has("panel") && hand.has("Label"));
    // The settings of the menu stay beside it, with a color of their own.
    assert!(hand.has("Name") && hand.has("highlight") && hand.has("color"));
    let (same, narrower) = middle(&mut hand);
    assert_eq!(same, ring);
    assert!(narrower < wide);
    hand.press("escape");
    assert!(!hand.has("panel"));
    assert_eq!(middle(&mut hand), (ring, wide));
    assert!(hand.see(|editor| editor.is_menu_open()));

    // The arrow keys can be on an empty slot, and a page can change, and nothing jumps.
    hand.click_nth("slot", 0);
    hand.click_nth("page", 1);
    assert_eq!(hand.selected(), (Some(0), Some("three".to_owned())));
    assert_eq!(middle(&mut hand).1, narrower);
    hand.click_nth("page", 0);
    hand.click_nth("slot", 0);
    hand.press("right");
    assert_eq!(hand.selected(), (Some(1), None));
    assert_eq!(middle(&mut hand).1, narrower);
    assert!(hand.has("action"));
    hand.click("back");
    assert!(!hand.has("panel"));

    // Escape goes back from the settings of the menu when the keyboard is there.
    hand.click_nth("slot", 0);
    hand.click("Name");
    hand.press("escape");
    hand.press("escape");
    assert!(hand.is_listed(0) && hand.has("panel"));
    hand.press("down");
    assert!(hand.is_listed(1) && !hand.has("panel"));
}

#[gpui_kit::test]
fn each_color_goes_where_it_was_picked(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 0);
    hand.act(|window, cx| window.within("panel").click("Blue", cx));
    let color = hand.see(|editor| editor.item().unwrap().color);
    assert!(color.is_some());
    assert_eq!(hand.menu().appearance.color, None);
    hand.scroll_down();
    hand.act(|window, cx| window.within("menu-settings").click("Red", cx));
    let highlight = hand.menu().appearance.color;
    assert!(highlight.is_some() && highlight != color);
    assert_eq!(hand.see(|editor| editor.item().unwrap().color), color);
}

/// In the smallest window the panel takes the place of the column, and the ring stays. At a larger
/// interface scale everything is below the ring.
#[gpui_kit::test]
fn small_windows_reach_everything(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let ids = add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    let left = |hand: &mut Hand| hand.act(|window, _| window.find("ring").bounds().left());

    hand.resize(820.0, 520.0);
    let before = left(&mut hand);
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 0);
    assert!(hand.has("Label") && !hand.has("menu-settings"));
    assert_eq!(left(&mut hand), before);
    hand.press("escape");
    assert!(hand.has("menu-settings") && !hand.has("panel"));
    hand.mouse_back("ring");
    assert!(hand.is_listed(0));

    // Narrower than the window can be made, as a large scale does.
    hand.resize(640.0, 520.0);
    assert!(hand.has("menu-picker") && hand.has("menus"));
    hand.press("down");
    hand.press("enter");
    assert_eq!(hand.see(|editor| editor.menu().unwrap().id.clone()), ids[1]);
    assert!(hand.has("menu-settings"));
    hand.press("escape");
    assert!(hand.has("menus") && hand.is_focused(("menu", 1usize)));
    hand.press("up");
    hand.scroll_page(2000.0);
    hand.click_nth("slot", 0);
    assert!(hand.has("Label") && !hand.has("ring"));
    hand.click("back");
    assert!(hand.has("ring") && hand.has("menus"));
    // A new one is scrolled to its name.
    hand.scroll_page(-2000.0);
    hand.click("add-menu");
    assert!(hand.is_focused("Name"));
    assert!(hand.is_inside("Name", "stage") && hand.is_inside("menu-back", "stage"));
}

/// The list is longer than the window, and the ring is above it.
#[gpui_kit::test]
fn below_the_ring_the_page_scrolls_to_what_was_opened(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let store = app.services.radial.store().unwrap();
    for number in 0..25 {
        let menu = RadialMenu::new(format!("Menu {number}"));
        store.edit(|library| library.add_menu(menu)).unwrap();
    }
    let mut hand = Hand::new(&app, cx);
    hand.resize(640.0, 600.0);
    let in_sight = |hand: &mut Hand, index: usize| {
        hand.is_focused(("menu", index)) && hand.is_inside(("menu", index), "stage")
    };
    for index in [3, 24] {
        hand.scroll_page(if index == 24 { -3000.0 } else { -200.0 });
        hand.click_nth("menu", index);
        assert!(hand.see(|editor| editor.is_menu_open()));
        assert!(hand.is_inside("menu-back", "stage"), "{index}");
        hand.press("escape");
        assert!(in_sight(&mut hand, index), "{index}");
    }
    hand.press("home");
    assert!(in_sight(&mut hand, 0));
    for index in 1..=15 {
        hand.press("down");
        assert!(in_sight(&mut hand, index), "{index}");
    }
    hand.press("end");
    assert!(in_sight(&mut hand, 24));
    // Whoever scrolls away is left there.
    hand.scroll_page(3000.0);
    assert!(hand.is_inside("ring", "stage") && !hand.is_inside(("menu", 24usize), "stage"));
}

/// The panel makes the ring move, and the second click must not hit what comes there.
#[gpui_kit::test]
fn a_double_click_is_like_one(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    for (width, height) in [(1080.0, 720.0), (900.0, 600.0), (640.0, 600.0)] {
        hand.resize(width, height);
        for slot in 0..8 {
            hand.double_click_in_place(("slot", slot));
            assert_eq!(hand.see(|editor| editor.slot()), Some(slot), "{width}");
            let labels = hand.labels();
            let panel = match labels[slot] {
                Some(_) => Panel::Item,
                None => Panel::Actions,
            };
            assert_eq!(hand.see(|editor| editor.panel()), panel, "{slot} {width}");
            // The way back is one step as well.
            hand.act(|_, _| {});
            while hand.see(|editor| editor.panel()) != Panel::Closed {
                hand.click("back");
            }
            assert_eq!(hand.labels(), labels);
        }
    }
    hand.resize(900.0, 600.0);
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 0);
    hand.double_click_in_place("back");
    assert!(hand.see(|editor| editor.is_menu_open()) && !hand.has("panel"));
    hand.double_click_in_place("menu-back");
    // Below the row there is the field with the shortcut then, which would start to record.
    for index in 0..3 {
        hand.double_click_in_place(("menu", index));
        assert!(hand.see(|editor| editor.is_menu_open()));
        assert!(hand.is_focused("menu-settings"), "{index}");
        hand.press("escape");
        assert!(hand.is_listed(index));
    }
    // The pages stay where they are.
    hand.resize(1080.0, 720.0);
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 1);
    hand.double_click_in_place(("page", 1usize));
    assert!(hand.is_focused("Name of the page"));
}

#[gpui_kit::test]
fn the_ring_moves_over_for_the_panel(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::moving(&app, cx);
    hand.resize(1080.0, 720.0);
    let left =
        |hand: &mut Hand| hand.act(|window, _| f32::from(window.find("ring").bounds().left()));
    let start = left(&mut hand);
    hand.click_nth("slot", 0);
    let mut places = vec![start];
    for frame in 0..40 {
        hand.cx.executor().advance_clock(Duration::from_millis(16));
        places.push(left(&mut hand));
        if frame == 0 {
            // A slot is hit where it is right now.
            hand.click_nth("slot", 4);
            assert_eq!(hand.see(|editor| editor.slot()), Some(4));
        }
    }
    let end = places[places.len() - 1];
    assert!((start - end - 128.5).abs() < 1.0, "{places:?}");
    assert!(places.windows(2).all(|two| two[1] <= two[0]), "{places:?}");
    assert!(
        places.windows(2).all(|two| two[0] - two[1] < 60.0),
        "{places:?}"
    );
    assert!((places[20] - end).abs() < 1.0, "{places:?}");

    // And back, from the middle of the way.
    hand.press("escape");
    for _ in 0..40 {
        hand.cx.executor().advance_clock(Duration::from_millis(16));
        left(&mut hand);
    }
    assert!((left(&mut hand) - start).abs() < 1.0);
}

/// Tab scrolls to every control that it leads to, in the column, the panel and the whole page.
#[gpui_kit::test]
fn tab_never_leaves_the_window(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    hand.click_nth("menu", 0);
    let mut walk = |width: f32, height: f32, outer: &'static str, ids: &[&'static str]| {
        hand.resize(width, height);
        let mut seen = Vec::new();
        for _ in 0..60 {
            hand.press("tab");
            for id in ids {
                if hand.has(*id) && hand.is_focused(*id) {
                    assert!(hand.is_inside(*id, outer), "{id} at {width}x{height}");
                    seen.push(*id);
                }
            }
        }
        for id in ids {
            assert!(seen.contains(id), "{id} at {width}x{height}: {seen:?}");
        }
    };
    let settings = ["record", "place", "highlight", "copy-menu", "delete-menu"];
    walk(900.0, 600.0, "settings-list", &settings);
    walk(900.0, 400.0, "settings-list", &settings);
    walk(640.0, 400.0, "stage", &settings);
    hand.resize(1080.0, 720.0);
    hand.click_nth("slot", 0);
    hand.resize(1080.0, 400.0);
    let mut seen = Vec::new();
    for _ in 0..60 {
        hand.press("tab");
        for id in ["color", "enabled", "remove-item"] {
            if hand.is_focused(id) {
                assert!(hand.is_inside(id, "panel"), "{id}");
                seen.push(id);
            }
        }
    }
    assert!(seen.len() >= 3, "{seen:?}");
}

#[gpui_kit::test]
fn a_long_shortcut_stays_in_the_column(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let id = add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    hand.click_nth("menu", 0);
    let field = |hand: &mut Hand| {
        hand.act(|window, _| {
            let (field, name) = (window.find("record").bounds(), window.find("Name").bounds());
            assert!(field.right() <= name.right(), "{field:?} {name:?}");
            f32::from(field.size.height)
        })
    };
    assert_eq!(field(&mut hand), 32.0);
    let long = "Ctrl+Alt+Shift+Super+F12".parse::<Shortcut>().unwrap();
    let store = app.services.radial.store().unwrap();
    store
        .edit(|library| library.set_shortcut(&id, Some(long)))
        .unwrap();
    settle(hand.cx, "the shortcut", |_| {
        app.services.radial.library().menus[0].shortcut == Some(long)
    });
    hand.act(|_, _| {});
    // All of the keys can be read, in two lines. The signs of macOS fit into one.
    let expected = if cfg!(target_os = "macos") {
        32.0
    } else {
        56.0
    };
    assert_eq!(field(&mut hand), expected);
}

#[gpui_kit::test]
fn a_menu_can_open_with_more_modifiers_held(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let id = add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    hand.click_nth("menu", 0);
    let store = app.services.radial.store().unwrap();
    store
        .edit(|library| library.set_shortcut(&id, "F9".parse().ok()))
        .unwrap();
    let binding = format!("radial:{id}");
    let also = |app: &Headless| {
        let bound = app.keys.bound();
        let own = bound.iter().find(|spec| spec.id == binding);
        own.map(|spec| spec.also.len())
    };
    settle(hand.cx, "the shortcut", |_| also(&app) == Some(0));
    hand.act(|_, _| {});
    hand.act(|window, cx| window.click("more-modifiers", cx));
    settle(hand.cx, "the combinations", |_| also(&app) > Some(0));
    assert!(app.services.radial.library().menus[0].more_modifiers);
}

#[gpui_kit::test]
fn the_page_is_as_it_was_left(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let ids = add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    let state = |hand: &mut Hand| {
        hand.see(|editor| (editor.menu().unwrap().id.clone(), editor.is_menu_open()))
    };
    hand.click_nth("menu", 1);
    // Another page of the window.
    hand.click("page-macros");
    assert!(!hand.has("menu-settings"));
    hand.click("page-radial_menus");
    assert!(hand.has("menu-settings"));
    assert_eq!(state(&mut hand), (ids[1].clone(), true));

    // Another window.
    for is_open in [true, false] {
        if !is_open {
            hand.click("menu-back");
        }
        let closed = hand.window;
        app.services.request(Request::HideAll);
        settle(hand.cx, "closing", |cx| !cx.windows().contains(&closed));
        let (page, window) = app.open_page::<Editor>(hand.cx);
        assert_ne!(window, closed);
        (hand.page, hand.window) = (page, window);
        assert_eq!(state(&mut hand), (ids[1].clone(), is_open));
        assert_eq!(hand.has("menu-settings"), is_open);
    }
}

#[gpui_kit::test]
fn a_slot_gets_an_action_a_label_and_an_icon(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);

    // An empty slot asks what it should do.
    hand.click_nth("slot", 1);
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Actions);
    hand.act(|window, cx| {
        window.input("toggle palette", cx);
        window.press("enter", cx);
    });
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Item);
    let item = hand.see(|editor| editor.item().cloned()).unwrap();
    assert_eq!(item.action, Invocation::new("palette.toggle"));
    assert_eq!(hand.labels()[1].as_deref(), Some(item.label.as_str()));

    hand.write("Label", "Find");
    assert_eq!(hand.labels()[1].as_deref(), Some("Find"));
    // This one takes nothing.
    assert!(!hand.act(|window, _| window.try_find("Arguments").is_some()));
    hand.click("action");
    hand.act(|window, cx| {
        window.input("open radial menu", cx);
        window.press("enter", cx);
    });
    let args = |hand: &mut Hand| hand.see(|editor| editor.item().unwrap().action.args.clone());
    hand.write("Arguments", "{\"text\": ");
    assert_eq!(args(&mut hand), json!(null));
    hand.write("Arguments", "{\"text\": \"2+2\"}");
    assert_eq!(args(&mut hand), json!({ "text": "2+2" }));

    hand.click("icon");
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Icons);
    hand.act(|window, cx| {
        window.input("rocket", cx);
        window.press("enter", cx);
    });
    assert!(hand.see(|editor| editor.item().unwrap().icon.is_some()));
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Item);

    // Another action keeps the label that was typed.
    hand.click("action");
    hand.act(|window, cx| {
        window.input("test.two", cx);
        window.press("enter", cx);
    });
    let item = hand.see(|editor| editor.item().cloned()).unwrap();
    assert_eq!(
        (item.label.as_str(), item.action.command.as_str()),
        ("Find", "test.two")
    );

    hand.click("enabled");
    assert!(!hand.see(|editor| editor.item().unwrap().enabled));
    hand.click("copy-item");
    let labels = hand.labels();
    let copies = labels.iter().flatten().filter(|label| *label == "Find");
    assert_eq!(copies.count(), 2);
    hand.click("remove-item");
    assert_eq!(hand.labels().iter().flatten().count(), 4);
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Closed);
}

#[gpui_kit::test]
fn items_and_pages_are_moved_with_the_mouse(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let at = |labels: &[Option<String>], slot: usize| labels[slot].clone().unwrap_or_default();

    hand.drag(("slot", 0), ("slot", 4));
    let labels = hand.labels();
    assert_eq!(
        (at(&labels, 0).as_str(), at(&labels, 4).as_str()),
        ("two", "one")
    );
    assert_eq!(hand.see(|editor| editor.slot()), Some(4));
    hand.drag(("slot", 4), ("slot", 3));
    let labels = hand.labels();
    assert_eq!(
        (at(&labels, 3).as_str(), at(&labels, 4).as_str()),
        ("one", "")
    );

    // Onto the other page, which is then shown.
    hand.drag(("slot", 3), ("page", 1));
    let labels = hand.labels();
    assert_eq!(
        (at(&labels, 0).as_str(), at(&labels, 1).as_str()),
        ("three", "one")
    );
    assert_eq!(
        hand.see(|editor| editor.page().unwrap().name.clone()),
        "More"
    );

    hand.act(|window, cx| window.double_click(("page", 1usize), cx));
    hand.act(|window, cx| {
        window.input("Extras", cx);
        window.press("enter", cx);
    });
    // Rename, initial, left, copy, delete.
    hand.page_menu(1);
    let menu = hand.menu();
    assert_eq!(menu.pages[1].name, "Extras");
    assert_eq!(menu.initial_page, menu.pages[1].id);
    hand.page_menu(1);
    assert_eq!(hand.menu().pages[0].name, "Extras");
    hand.drag(("page", 0), ("page", 1));
    assert_eq!(hand.menu().pages[1].name, "Extras");

    let slots = |hand: &mut Hand| hand.labels().len();
    let before = slots(&mut hand);
    hand.click("fewer");
    assert_eq!(slots(&mut hand), before - 1);
    hand.click("more");
    hand.click("more");
    assert_eq!(slots(&mut hand), (before + 1).min(deck_radial::MAX_SLOTS));

    // Rename, left, copy, delete: it is the initial page, and the last.
    hand.page_menu(2);
    assert_eq!(hand.menu().pages.len(), 3);
    hand.click("add-page");
    assert_eq!(hand.menu().pages.len(), 4);
    assert_eq!(hand.labels().iter().flatten().count(), 0);
}

#[gpui_kit::test]
fn a_slot_is_selected_anywhere_on_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let menu = add_menu(&app, Activation::Hold);
    let store = app.services.radial.store().unwrap();
    let (first, second) = store
        .edit(|library| {
            let pages = &library.menu(&menu).unwrap().pages;
            let (first, second) = (pages[0].id.clone(), pages[1].id.clone());
            library.page_mut(&first)?.slots = deck_radial::Slots::empty(2).unwrap();
            library.page_mut(&second)?.slots = deck_radial::Slots::empty(3).unwrap();
            for slot in 0..2 {
                let item = RadialItem::new("one", Invocation::new("test.one"));
                library.add_item(&first, Some(slot), item)?;
            }
            for slot in 0..3 {
                let item = RadialItem::new("one", Invocation::new("test.one"));
                library.add_item(&second, Some(slot), item)?;
            }
            Ok((first, second))
        })
        .unwrap();
    let mut hand = Hand::new(&app, cx);
    let page = hand.page.clone();

    // The ends of the upper half, far from its label.
    for x in [-0.97, 0.97] {
        hand.act(|_, cx| page.update(cx, |page, cx| page.select_page(&first, cx)));
        hand.click_ring(x, -0.15);
        assert_eq!(hand.selected().0, Some(0), "{x}");
        hand.click_ring(x, 0.15);
        assert_eq!(hand.selected().0, Some(1), "{x}");
    }
    hand.act(|_, cx| page.update(cx, |page, cx| page.select_page(&second, cx)));
    hand.click_ring(0.85, 0.35);
    assert_eq!(hand.selected().0, Some(1));
    hand.click_ring(0.15, 0.95);
    assert_eq!(hand.selected().0, Some(1));
    hand.click_ring(-0.15, 0.95);
    assert_eq!(hand.selected().0, Some(2));
}

#[gpui_kit::test]
fn everything_on_the_ring_works_with_the_keyboard(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let item = |slot: usize, label: &str| (Some(slot), Some(label.to_owned()));

    hand.click_nth("slot", 0);
    assert_eq!(hand.selected(), item(0, "one"));
    hand.act(|window, cx| {
        let ring = window.find("ring").bounds();
        assert!(ring.size.width > gpui_kit::px(300.0));
        window.press("alt-right", cx);
    });
    assert_eq!(hand.selected(), item(1, "one"));
    // Exchanged with what is there, and around the end.
    hand.press("alt-right");
    assert_eq!(hand.selected(), item(2, "one"));
    assert_eq!(hand.labels()[1].as_deref(), Some("missing"));
    for _ in 0..3 {
        hand.press("alt-left");
    }
    let last = hand.labels().len() - 1;
    assert_eq!(hand.selected(), item(last, "one"));

    hand.press("alt-pagedown");
    assert_eq!(hand.selected(), item(1, "one"));
    assert_eq!(hand.labels()[0].as_deref(), Some("three"));
    // There is no page after it.
    hand.press("alt-pagedown");
    assert_eq!(hand.selected(), item(1, "one"));
    hand.press("alt-pageup");
    assert_eq!(hand.selected(), item(0, "one"));

    // Removed, and brought back to where it was.
    hand.press("delete");
    assert_eq!(hand.selected(), (None, None));
    assert_eq!(hand.labels()[0], None);
    hand.click("undo-removal");
    assert_eq!(hand.selected(), item(0, "one"));
    assert!(!hand.act(|window, _| window.try_find("undo-removal").is_some()));

    hand.click_nth("slot", 0);
    hand.press("escape");
    assert_eq!(hand.selected(), (None, None));
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Closed);

    // The offer can be closed, and the item stays away.
    hand.click_nth("slot", 0);
    hand.press("delete");
    hand.click("close-undo");
    assert!(!hand.act(|window, _| window.try_find("undo-removal").is_some()));
    assert_eq!(hand.labels()[0], None);
}

#[gpui_kit::test]
fn the_icons_are_a_grid_for_the_arrow_keys(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let all = rizzy_deck::pages::radial::choices::search_icons("");
    let pick = |hand: &mut Hand, keys: &[&str]| {
        hand.click("icon");
        for key in keys {
            hand.press(key);
        }
        hand.press("enter");
        assert_eq!(hand.see(|editor| editor.panel()), Panel::Item);
        hand.see(|editor| editor.item().unwrap().icon.clone())
    };
    hand.click_nth("slot", 0);
    // The first entry is to have none.
    let third = pick(&mut hand, &["right", "right", "right"]);
    assert_eq!(third.as_ref(), Some(&all[2]));
    // It opens on the icon that the item has.
    let below = pick(&mut hand, &["down", "left"]);
    assert_eq!(below.as_ref(), Some(&all[7]));
    // The search field has a use for these keys as well.
    let eighth = pick(&mut hand, &["pagedown", "pageup", "left", "right"]);
    assert_eq!(eighth.as_ref(), Some(&all[7]));
    assert_eq!(pick(&mut hand, &["end", "home"]), None);
}

#[gpui_kit::test]
fn the_middle_can_have_an_action(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let choose = |hand: &mut Hand, name: &str| {
        hand.click("action");
        hand.act(|window, cx| {
            window.input(name, cx);
            window.press("enter", cx);
        });
        assert_eq!(hand.see(|editor| editor.panel()), Panel::Center);
        hand.menu().center
    };
    hand.click_ring(0.0, 0.0);
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Center);
    let two = Some(Invocation::new("test.two"));
    assert_eq!(choose(&mut hand, "test.two"), two);
    assert_eq!(choose(&mut hand, "cancel"), None);
    hand.press("escape");
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Closed);
}

#[gpui_kit::test]
fn the_size_is_saved_when_the_slider_rests(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let size = hand.see(|editor| editor.size_slider().clone());
    let before = hand.menu().appearance;
    let changes = app.services.radial.store().unwrap().subscribe();
    for step in 1..=20 {
        let value = 1.0 + 0.05 * step as f32;
        size.update(hand.cx, |_, cx| {
            cx.emit(SliderEvent::Change(SliderValue::Single(value)));
        });
    }
    hand.cx.run_until_parked();
    assert_eq!(hand.menu().appearance, before);
    assert_eq!(changes.try_iter().count(), 0);
    // The keyboard does not say when it is done.
    hand.cx.executor().advance_clock(Duration::from_millis(500));
    hand.cx.run_until_parked();
    assert!((hand.menu().appearance.radius / before.radius - 2.0).abs() < 0.01);
    assert_eq!(changes.try_iter().count(), 1);

    let release = SliderValue::Single(1.5);
    size.update(hand.cx, |_, cx| cx.emit(SliderEvent::Change(release)));
    size.update(hand.cx, |_, cx| cx.emit(SliderEvent::Release(release)));
    hand.cx.run_until_parked();
    assert!((hand.menu().appearance.radius / before.radius - 1.5).abs() < 0.01);
}

#[gpui_kit::test]
fn trying_a_menu_shows_the_overlay_and_a_click_closes_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    soon("opening the capture", || app.radial.pointer().is_some());
    let mouse = app.radial.pointer().unwrap();
    assert!(!is_open(hand.cx));

    // With the page that is shown.
    hand.click_nth("page", 1);
    hand.click("try");
    settle(hand.cx, "opening the overlay", is_open);
    assert_eq!(overlay_state(hand.cx), Some((1, None)));
    assert!(mouse.is_captured());
    mouse.send(PointerEvent::Scrolled { dx: 0.0, dy: 1.0 });
    settle(hand.cx, "turning the page", |cx| {
        overlay_state(cx) == Some((0, None))
    });
    mouse.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
    settle(hand.cx, "the highlight", |cx| {
        overlay_state(cx) == Some((0, Some(0)))
    });
    // The same slot of the next page.
    mouse.send(PointerEvent::Scrolled { dx: 0.0, dy: 1.0 });
    settle(hand.cx, "turning with a highlight", |cx| {
        overlay_state(cx) == Some((1, Some(0)))
    });
    std::thread::sleep(HOLD);
    mouse.send(PointerEvent::Button {
        button: deck_core::keys::MouseButton::Left,
        pressed: true,
    });
    settle(hand.cx, "closing the overlay", |cx| !is_open(cx));
    assert!(!mouse.is_captured());

    // The editor is as it was.
    assert_eq!(
        hand.see(|editor| editor.page().unwrap().name.clone()),
        "More"
    );
}

/// The desktop closes the window, for example with its screen.
#[gpui_kit::test]
fn without_its_window_a_menu_is_over(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Tap);
    let mut hand = Hand::new(&app, cx);
    soon("opening the capture", || app.radial.pointer().is_some());
    let mouse = app.radial.pointer().unwrap();
    for _ in 0..2 {
        hand.click("try");
        settle(hand.cx, "opening the overlay", is_open);
        assert!(mouse.is_captured());
        let windows = hand.cx.windows();
        let overlay = windows.iter().find_map(|it| it.downcast::<OverlayView>());
        overlay
            .unwrap()
            .update(hand.cx, |_, window, _| window.remove_window())
            .unwrap();
        settle(hand.cx, "letting go of the mouse", |_| !mouse.is_captured());
    }
}

/// The shape of the highlight in the overlay.
fn overlay_shape(cx: &mut TestAppContext) -> Option<Shape> {
    let now = cx.executor().now();
    let overlay = (cx.windows().into_iter()).find_map(|window| window.downcast::<OverlayView>())?;
    let shape = overlay.read_with(cx, |view, _| view.highlight(now));
    shape.ok().flatten()
}

/// Draws the overlay, some milliseconds later.
fn later(cx: &mut TestAppContext, ms: u64) -> Option<Shape> {
    cx.executor().advance_clock(Duration::from_millis(ms));
    let overlay = (cx.windows().into_iter()).find_map(|window| window.downcast::<OverlayView>())?;
    let window: AnyWindowHandle = overlay.into();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    overlay_shape(cx)
}

/// Opens the overlay over a pretended mouse.
fn open_overlay(hand: &mut Hand) -> FakePointer {
    let app = hand.app;
    soon("opening the capture", || app.radial.pointer().is_some());
    hand.click("try");
    settle(hand.cx, "opening the overlay", is_open);
    app.radial.pointer().unwrap()
}

#[gpui_kit::test]
fn the_cursor_becomes_the_highlight(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::moving(&app, cx);
    let mouse = open_overlay(&mut hand);
    let moved = |hand: &mut Hand, x: f64, y: f64, slot: Option<usize>| {
        let before = later(hand.cx, 0).unwrap();
        mouse.send(PointerEvent::Moved(Point::new(x, y)));
        settle(hand.cx, "following the mouse", |cx| {
            let shape = later(cx, 0).unwrap();
            // Only a circle has moved before any time has passed.
            let has_moved = before.landed > 0.0 || slot.is_some() || shape != before;
            overlay_state(cx).map(|state| state.1) == Some(slot) && has_moved
        });
    };

    // A circle in the middle, which follows at once.
    let circle = later(hand.cx, 200).unwrap();
    assert_eq!((circle.landed, circle.center()), (0.0, Point::ZERO));
    moved(&mut hand, 0.0, -20.0, None);
    let circle = later(hand.cx, 0).unwrap();
    assert_eq!(circle.landed, 0.0);
    assert!((circle.center() - Point::new(0.0, -20.0)).length() < 1e-6);

    // It becomes the tile of the first slot.
    moved(&mut hand, 0.0, -40.0, Some(0));
    let half = later(hand.cx, 40).unwrap();
    assert!(half.landed > 0.0 && half.landed < 1.0, "{half:?}");
    let tile = later(hand.cx, 120).unwrap();
    assert_eq!((tile.landed, tile.angle), (1.0, 0.0));
    // The page is turned under it.
    mouse.send(PointerEvent::Scrolled { dx: 0.0, dy: 1.0 });
    settle(hand.cx, "turning the page", |cx| {
        overlay_state(cx) == Some((1, Some(0)))
    });
    assert_eq!(later(hand.cx, 0), Some(tile));
    mouse.send(PointerEvent::Scrolled { dx: 0.0, dy: -1.0 });
    settle(hand.cx, "turning back", |cx| {
        overlay_state(cx) == Some((0, Some(0)))
    });
    assert_eq!(later(hand.cx, 0), Some(tile));

    // Half of the ring away, by the side of the pointer.
    moved(&mut hand, 5.0, 140.0, Some(4));
    let half = later(hand.cx, 30).unwrap();
    assert!(half.landed == 1.0 && half.center().x > 50.0, "{half:?}");
    later(hand.cx, 120);
    // This one cannot be picked: the circle, dimmed.
    moved(&mut hand, 100.0, -80.0, None);
    let dimmed = later(hand.cx, 150).unwrap();
    assert_eq!(dimmed.landed, 0.0);
    assert!(dimmed.tint[1] < circle.tint[1] && dimmed.tint[3] == 1.0);

    // What is picked is what is meant, however far the shape is.
    moved(&mut hand, -80.0, -90.0, Some(0));
    assert_eq!(
        later(hand.cx, 5).map(|shape| shape.landed < 1.0),
        Some(true)
    );
    std::thread::sleep(HOLD);
    invoked(&app);
    mouse.send(PointerEvent::Button {
        button: deck_core::keys::MouseButton::Left,
        pressed: true,
    });
    settle(hand.cx, "closing the overlay", |cx| !is_open(cx));
    assert!(!mouse.is_captured());
}

#[gpui_kit::test]
fn the_cursor_can_be_off_and_motion_reduced(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    app.services
        .settings
        .update::<RadialSettings>(|radial| radial.show_cursor = false)
        .unwrap();
    let mut hand = Hand::moving(&app, cx);
    let on = |hand: &mut Hand, slot: usize| {
        settle(hand.cx, "the highlight", |cx| {
            later(cx, 0);
            overlay_state(cx) == Some((0, Some(slot)))
        });
    };
    let mouse = open_overlay(&mut hand);
    assert_eq!(later(hand.cx, 200), None);
    mouse.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
    on(&mut hand, 0);
    let first = later(hand.cx, 200).unwrap();
    mouse.send(PointerEvent::Moved(Point::new(5.0, 200.0)));
    on(&mut hand, 4);
    let half = later(hand.cx, 30).unwrap();
    assert!(half.angle > first.angle && half.landed == 1.0, "{half:?}");
    app.services.radial.cancel().unwrap();
    settle(hand.cx, "closing the overlay", |cx| !is_open(cx));

    app.services
        .settings
        .update::<Looks>(|looks| looks.reduce_motion = true)
        .unwrap();
    settle(hand.cx, "reducing motion", |cx| cx.read(App::reduce_motion));
    let mouse = open_overlay(&mut hand);
    later(hand.cx, 0);
    mouse.send(PointerEvent::Moved(Point::new(0.0, -90.0)));
    on(&mut hand, 0);
    // In its place from the start, and only its color comes.
    let half = later(hand.cx, 20).unwrap();
    assert_eq!((half.landed, half.angle), (1.0, first.angle));
    assert!(half.tint[3] > 0.0 && half.tint[3] < 1.0);
    app.services.radial.cancel().unwrap();
    settle(hand.cx, "closing the overlay", |cx| !is_open(cx));
}

/// Without a capture the window sees the pointer, and says so.
#[gpui_kit::test]
fn the_cursor_follows_the_pointer_of_the_window(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::moving(&app, cx);
    soon("opening the capture", || app.radial.pointer().is_some());
    let failure = CaptureError::NoMouse(Vec::new());
    app.radial.pointer().unwrap().fail_with(Some(failure));
    let news = app.services.radial.news();
    open_overlay(&mut hand);
    let session = opened(&news).session;
    for (at, landed) in [
        (Point::new(12.0, -9.0), 0.0),
        (Point::new(3.0, -700.0), 1.0),
    ] {
        app.services
            .radial
            .report(session, SessionEvent::PointerAt(at));
        settle(hand.cx, "following the pointer", |cx| {
            later(cx, 200).is_some_and(|shape| {
                shape.landed == landed && (landed == 1.0 || (shape.center() - at).length() < 1e-6)
            })
        });
    }
}

#[gpui_kit::test]
fn the_ring_of_the_editor_shows_the_same(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::moving(&app, cx);
    let shape = |hand: &mut Hand, ms: u64| {
        hand.cx.executor().advance_clock(Duration::from_millis(ms));
        hand.act(|_, _| {});
        let now = hand.cx.executor().now();
        hand.see(|editor| editor.highlight(now))
    };
    let point = |hand: &mut Hand, x: f32, y: f32| {
        hand.act(|window, cx| {
            let middle = window.find("ring").bounds().center();
            let to = middle + gpui_kit::point(gpui_kit::px(x), gpui_kit::px(y));
            let event = gpui_kit::MouseMoveEvent {
                position: to,
                pressed_button: None,
                modifiers: Default::default(),
            };
            window.dispatch_event(gpui_kit::PlatformInput::MouseMove(event), cx);
        });
    };
    assert_eq!(shape(&mut hand, 0), None);
    point(&mut hand, 10.0, 20.0);
    let circle = shape(&mut hand, 200).unwrap();
    assert_eq!(circle.landed, 0.0);
    assert!((circle.center() - Point::new(10.0, 20.0)).length() < 1.0);
    point(&mut hand, 0.0, -125.0);
    let half = shape(&mut hand, 30).unwrap();
    assert!(half.landed > 0.0 && half.landed < 1.0);
    let tile = shape(&mut hand, 200).unwrap();
    assert_eq!((tile.landed, tile.angle), (1.0, 0.0));
    // The command of this one does not exist.
    point(&mut hand, 125.0, 0.0);
    let dimmed = shape(&mut hand, 200).unwrap();
    assert!(dimmed.landed == 0.0 && dimmed.tint[1] < circle.tint[1]);
    // Away from the ring, the highlight is on what is selected.
    hand.click_nth("slot", 4);
    // The ring moves over for the panel first.
    shape(&mut hand, 400);
    point(&mut hand, 0.0, -125.0);
    assert_eq!(shape(&mut hand, 200), Some(tile));
    point(&mut hand, 0.0, -600.0);
    let selected = shape(&mut hand, 200).unwrap();
    assert!((selected.angle - std::f64::consts::PI).abs() < 1e-9);
    // Unless that cannot be picked: it only gets an outline, as the open menu never highlights it.
    hand.click_nth("slot", 2);
    point(&mut hand, 0.0, -600.0);
    assert_eq!(hand.see(|editor| editor.slot()), Some(2));
    assert_eq!(shape(&mut hand, 200), None);
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_menu(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    let ids = add_menus(&app);
    let mut hand = Hand::new(&app, cx);
    let menus = Menus(hand.window);
    let of_menu = ["Duplicate", "Delete"];
    menus.check(hand.cx, ("menu", 1_usize), &of_menu);
    // It is selected, and the list is still there.
    assert_eq!(hand.menu().id, ids[1]);
    assert!(hand.is_listed(1));
    menus.check_keys(hand.cx, &of_menu);

    menus.take(hand.cx, ("menu", 2_usize), "Delete");
    assert!(hand.act(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(app.services.radial.library().menus.len(), 3);
    hand.click("ok");
    settle(hand.cx, "deleting", |_| {
        app.services.radial.library().menu(&ids[2]).is_none()
    });
    hand.act(|_, _| {});
    menus.take(hand.cx, ("menu", 0_usize), "Duplicate");
    assert_eq!(app.services.radial.library().menus.len(), 3);
    assert_eq!(hand.menu().name, "Main copy");
}

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_an_item_and_a_page(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menu(&app, Activation::Hold);
    let mut hand = Hand::new(&app, cx);
    let menus = Menus(hand.window);
    let place = |hand: &mut Hand, x: f32, y: f32| {
        hand.act(|window, _| {
            let ring = window.find("ring").bounds();
            let radius = deck_radial::Appearance::default().radius as f32;
            let away = |along: f32| gpui_kit::px(along * radius);
            ring.center() + gpui_kit::point(away(x), away(y))
        })
    };
    let of_item = [
        "Can be picked",
        "Duplicate",
        "Move left",
        "Move right",
        "Move to page",
        "Remove",
    ];
    let of_page = [
        "Rename\u{2026}",
        "Set as initial page",
        "Move left",
        "Move right",
        "Duplicate",
        "Delete",
    ];

    // "one" is above the center.
    let ring = hand.act(|window, _| window.find("ring").bounds());
    let above = place(&mut hand, 0.0, -1.0);
    menus.right_click_at(hand.cx, above);
    assert_eq!(hand.selected(), (Some(0), Some("one".into())));
    assert_eq!(menus.items(hand.cx), of_item);
    assert_eq!(hand.act(|window, _| window.find("ring").bounds()), ring);
    let popup = hand.act(|window, _| window.find("popup-menu").bounds());
    assert!((popup.left() - above.x).abs() < gpui_kit::px(2.0));
    assert!((popup.top() - above.y).abs() < gpui_kit::px(2.0));
    hand.press("escape");
    assert!(menus.items(hand.cx).is_empty());
    assert_eq!(hand.selected().0, Some(0));
    menus.check_keys(hand.cx, &of_item);
    // With an item selected and its panel closed, the pages stay where they are, too.
    for page in [1_usize, 0] {
        menus.check(hand.cx, ("page", page), &of_page);
        assert_eq!(hand.act(|window, _| window.find("ring").bounds()), ring);
    }
    // Neither an empty place nor the center has something.
    for (x, y) in [(-1.0, 0.0), (0.0, 0.0)] {
        let at = place(&mut hand, x, y);
        menus.right_click_at(hand.cx, at);
        assert!(menus.items(hand.cx).is_empty(), "{x} {y}");
    }

    let is_enabled = |hand: &mut Hand| hand.see(|editor| editor.item().unwrap().enabled);
    for enabled in [false, true] {
        menus.right_click_at(hand.cx, above);
        menus.choose(hand.cx, "Can be picked");
        assert_eq!(is_enabled(&mut hand), enabled);
    }
    let count = |hand: &mut Hand| hand.labels().iter().flatten().count();
    let before = count(&mut hand);
    menus.right_click_at(hand.cx, above);
    menus.choose(hand.cx, "Duplicate");
    assert_eq!(count(&mut hand), before + 1);
    // The panel of the copy is open now, and the ring moved over for it.
    let above = place(&mut hand, 0.0, -1.0);
    // To the next slot and back.
    menus.right_click_at(hand.cx, above);
    menus.choose(hand.cx, "Move right");
    assert_eq!(hand.selected(), (Some(1), Some("one".into())));
    hand.press("alt-left");
    assert_eq!(hand.selected(), (Some(0), Some("one".into())));
    menus.right_click_at(hand.cx, above);
    menus.choose(hand.cx, "Remove");
    assert_eq!(count(&mut hand), before);
    assert_eq!(hand.labels()[0], None);

    // The pages.
    menus.check(hand.cx, ("page", 1_usize), &of_page);
    let shown = |hand: &mut Hand| {
        let page = hand.see(|editor| editor.page().unwrap().id.clone());
        hand.menu().page_index(&page)
    };
    assert_eq!(shown(&mut hand), Some(1), "it is the one that is shown");
    menus.take(hand.cx, ("page", 0_usize), "Duplicate");
    assert_eq!(hand.menu().pages.len(), 3);
}

const LONG: &str = "Zebra crossing with a very long name that no narrow panel has the room for";

/// Commands with a short and a long name, which "zebra" finds in this order.
fn add_zebras(app: &Headless) {
    for (id, title) in [("test.a", "Zebra"), ("test.b", LONG)] {
        let command = Command::new(id, title).with_category("Animals");
        let handler = Arc::new(|_: &Invocation| Ok(()));
        app.services.commands.register(command, handler);
    }
}

/// Moves the pointer to the corner of the window, where nothing is.
fn move_away(window: &mut Window, cx: &mut App) {
    let corner = gpui_kit::point(
        gpui_kit::px(1.0),
        window.viewport_size().height - gpui_kit::px(1.0),
    );
    let to = gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
        position: corner,
        pressed_button: None,
        modifiers: Default::default(),
    });
    window.dispatch_event(to, cx);
}

/// How many surfaces are drawn once the pointer has rested on the row for long enough, more than before.
fn tooltip_of(hand: &mut Hand, row: usize) -> usize {
    let count = |hand: &mut Hand| hand.act(|window, _| window.painted_quads().len());
    hand.act(move_away);
    hand.cx.executor().advance_clock(Duration::from_secs(2));
    hand.act(|window, cx| window.hover(("action", row), cx));
    let before = count(hand);
    for _ in 0..2 {
        hand.cx.executor().advance_clock(Duration::from_millis(250));
        hand.act(|_, _| {});
    }
    count(hand) - before
}

/// How far the text in this row is moved to the left. `None` if it does not move.
fn moved(hand: &mut Hand, row: usize) -> Option<f32> {
    hand.act(|window, _| {
        let texts = window.find_all("moving");
        let row = window.find(("action", row)).bounds();
        let text = texts.iter().find(|text| {
            let at = text.bounds().center().y;
            at > row.top() && at < row.bottom()
        })?;
        assert_eq!(texts.len(), 1, "one at a time");
        // Two insets and the icon are before a title.
        Some(f32::from(row.left() - text.bounds().left()) + 60.0)
    })
}

fn look_for_zebras(hand: &mut Hand) {
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 1);
    assert_eq!(hand.see(|editor| editor.panel()), Panel::Actions);
    hand.act(|window, cx| window.input("zebra", cx));
    hand.act(|_, _| {});
}

#[gpui_kit::test]
fn only_a_cut_action_has_a_tooltip_and_none_moves_with_less_motion(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menus(&app);
    add_zebras(&app);
    let mut hand = Hand::new(&app, cx);
    look_for_zebras(&mut hand);
    assert_eq!(tooltip_of(&mut hand, 0), 0);
    assert!(tooltip_of(&mut hand, 1) > 0);
    hand.press("down");
    for _ in 0..30 {
        hand.cx.executor().advance_clock(Duration::from_millis(100));
        assert_eq!(moved(&mut hand, 1), None);
    }
}

#[gpui_kit::test]
fn a_cut_action_moves_while_it_is_pointed_at_or_selected(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(folder.path()).unwrap();
    add_menus(&app);
    add_zebras(&app);
    let mut hand = Hand::moving(&app, cx);
    look_for_zebras(&mut hand);
    let places = |hand: &mut Hand, row: usize| -> Vec<Option<f32>> {
        (0..200)
            .map(|_| {
                hand.cx.executor().advance_clock(Duration::from_millis(100));
                moved(hand, row)
            })
            .collect()
    };
    // The selected one is short, and the long one is only there.
    assert!(places(&mut hand, 0).iter().all(Option::is_none));
    assert!(places(&mut hand, 1).iter().all(Option::is_none));

    let there_and_back = |places: Vec<Option<f32>>| {
        // A pause first.
        assert!(places[..5].iter().all(Option::is_none), "{places:?}");
        let moving: Vec<f32> = places.iter().copied().flatten().collect();
        let far = moving.iter().copied().fold(0.0, f32::max);
        assert!(far > moving[0] + 100.0, "{places:?}");
        // The end stays for a moment.
        let at_end = moving.iter().filter(|at| (far - **at).abs() < 0.5);
        assert!(at_end.count() >= 5, "{places:?}");
        assert!(places[places.len() - 1].is_none(), "{places:?}");
    };
    hand.act(|window, cx| window.hover(("action", 1usize), cx));
    there_and_back(places(&mut hand, 1));
    hand.act(move_away);
    hand.press("down");
    there_and_back(places(&mut hand, 1));

    // A panel with room for it has nothing to move.
    hand.resize(1600.0, 720.0);
    hand.press("up");
    hand.act(|window, cx| {
        window.drag(
            window.find("panel-edge").bounds().center(),
            gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(300.0)),
            cx,
        );
    });
    hand.act(|window, cx| window.hover(("action", 1usize), cx));
    let is_whole = hand.act(|window, _| window.find("panel").bounds().size.width);
    assert_eq!(is_whole, gpui_kit::px(520.0));
}

fn panel_width(hand: &mut Hand) -> f32 {
    hand.act(|window, _| f32::from(window.find("panel").bounds().size.width))
}

/// Drags the edge of the panel this far to the right.
fn drag_edge(hand: &mut Hand, by: f32) {
    hand.act(|window, cx| {
        let from = window.find("panel-edge").bounds().center();
        window.drag(
            from,
            from + gpui_kit::point(gpui_kit::px(by), gpui_kit::px(20.0)),
            cx,
        );
    });
}

#[gpui_kit::test]
fn the_panel_can_be_made_wider_and_stays_so(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let saved = |app: &Headless| {
        let settings = &app.services.settings;
        settings
            .get::<rizzy_deck::pages::radial::EditorSettings>()
            .panel_width
    };
    {
        let app = Headless::start(folder.path()).unwrap();
        add_menus(&app);
        let mut hand = Hand::new(&app, cx);
        hand.resize(1600.0, 720.0);
        hand.click_nth("menu", 0);
        hand.click_nth("slot", 0);
        assert_eq!(panel_width(&mut hand), 256.0);
        drag_edge(&mut hand, -100.0);
        assert_eq!(panel_width(&mut hand), 356.0);
        assert!(hand.has("menu-settings"));
        // Written once the hand rests.
        assert_eq!(saved(&app), None);
        hand.cx.executor().advance_clock(Duration::from_millis(500));
        hand.act(|_, _| {});
        assert_eq!(saved(&app), Some(356.0));

        // It ends somewhere.
        drag_edge(&mut hand, -700.0);
        assert_eq!(panel_width(&mut hand), 520.0);
        drag_edge(&mut hand, 700.0);
        assert_eq!(panel_width(&mut hand), 240.0);

        // The usual one, and the keyboard.
        hand.act(|window, cx| window.double_click("panel-edge", cx));
        assert_eq!(panel_width(&mut hand), 256.0);
        for _ in 0..60 {
            if hand.is_focused("panel-edge") {
                break;
            }
            hand.press("tab");
        }
        assert!(hand.is_focused("panel-edge"));
        hand.press("left");
        assert_eq!(panel_width(&mut hand), 272.0);
        hand.press("end");
        assert_eq!(panel_width(&mut hand), 520.0);
        for _ in 0..5 {
            hand.press("right");
        }
        assert_eq!(panel_width(&mut hand), 440.0);

        // A smaller window has less room, and the wish is kept. The ring keeps its place.
        hand.resize(1080.0, 720.0);
        assert_eq!(panel_width(&mut hand), 440.0);
        assert!(!hand.has("menu-settings"));
        let shows_ring = hand.act(|window, _| {
            let (ring, stage) = (window.find("ring").bounds(), window.find("stage").bounds());
            ring.left() >= stage.left() && ring.right() <= stage.right()
        });
        assert!(shows_ring);
        hand.press("escape");
        assert!(!hand.has("panel") && hand.has("menu-settings"));
        // Closing the window at once loses nothing.
        let closed = hand.window;
        app.services.request(Request::HideAll);
        settle(hand.cx, "closing", |cx| !cx.windows().contains(&closed));
        assert_eq!(saved(&app), Some(440.0));
    }
}

#[gpui_kit::test]
fn the_width_of_the_panel_is_there_after_a_restart(cx: &mut TestAppContext) {
    use rizzy_deck::pages::radial::EditorSettings;
    let folder = tempfile::tempdir().unwrap();
    {
        let app = Headless::start(folder.path()).unwrap();
        add_menus(&app);
        let update = (app.services.settings)
            .update::<EditorSettings>(|editor| editor.panel_width = Some(400.0));
        update.unwrap();
        app.services.settings.save().unwrap();
    }
    let app = Headless::start(folder.path()).unwrap();
    let mut hand = Hand::new(&app, cx);
    hand.resize(1600.0, 720.0);
    hand.click_nth("menu", 0);
    hand.click_nth("slot", 0);
    assert_eq!(panel_width(&mut hand), 400.0);
    // In the column, where its other edge is dragged.
    hand.resize(850.0, 720.0);
    let before = panel_width(&mut hand);
    drag_edge(&mut hand, -20.0);
    assert_eq!(panel_width(&mut hand), before - 20.0);
}
