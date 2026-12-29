//! What the windows above the others do to each other: which closes for which, and whose Escape is whose.

use deck_core::command::{Command, Invocation};
use deck_core::flume;
use deck_core::keys::Key;
use deck_core::shortcut::Trigger;
use deck_input::ActiveScreen;
use deck_radial::capture::fake::FakePointer;
use deck_radial::{Activation, MenuId, RadialItem, RadialMenu};
use deck_songs::service::QUESTION_VERSION;
use deck_songs::{SongSettings, fake};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use rizzy_deck::clipboard::HistoryView;
use rizzy_deck::emoji::EmojiPicker;
use rizzy_deck::pages::radial::overlay::OverlayView;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, RECOGNIZE, Request};
use rizzy_deck::shell::{AreaPicker, MainWindow};
use rizzy_deck::songs::SongView;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Test<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    menu: MenuId,
    _folder: tempfile::TempDir,
}

impl<'a> Test<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.songs.know(fake::song());
        let yes = |songs: &mut SongSettings| songs.answer(QUESTION_VERSION, true);
        app.services.settings.update(yes).unwrap();
        let handler = Arc::new(|_: &Invocation| Ok(()));
        (app.services.commands).register(Command::new("test.one", "One"), handler);
        let mut menu = RadialMenu::new("Main");
        menu.activation = Activation::Tap;
        let page = menu.initial_page.clone();
        let item = RadialItem::new("One", Invocation::new("test.one"));
        let store = app.services.radial.store().unwrap();
        let menu = store
            .edit(|library| {
                let menu = library.add_menu(menu)?;
                library.add_item(&page, Some(0), item)?;
                Ok(menu)
            })
            .unwrap();
        app.install(cx);
        let until = Instant::now() + Duration::from_secs(20);
        while app.radial.pointer().is_none() {
            assert!(Instant::now() < until, "the capture did not open");
            std::thread::sleep(Duration::from_millis(2));
        }
        Self {
            cx,
            app,
            menu,
            _folder: folder,
        }
    }

    /// The windows that are open, by what is in them.
    fn windows(&mut self) -> Vec<(&'static str, AnyWindowHandle)> {
        let mut all = Vec::new();
        for window in self.cx.windows() {
            #[cfg(target_os = "linux")]
            let host = host::name(window, self.cx);
            #[cfg(not(target_os = "linux"))]
            let host = None;
            let name = if let Some(name) = host {
                name
            } else if window.downcast::<OverlayView>().is_some() {
                "ring"
            } else if window.downcast::<AreaPicker>().is_some() {
                "area"
            } else if let Some(root) = window.downcast::<Root>() {
                let view = root.read_with(self.cx, |root, _| root.view().clone());
                let Ok(view) = view else { continue };
                if view.clone().downcast::<PaletteView>().is_ok() {
                    "palette"
                } else if view.clone().downcast::<HistoryView>().is_ok() {
                    "clipboard"
                } else if view.clone().downcast::<EmojiPicker>().is_ok() {
                    "emoji"
                } else if view.clone().downcast::<SongView>().is_ok() {
                    "song"
                } else if view.downcast::<MainWindow>().is_ok() {
                    "main"
                } else {
                    "other"
                }
            } else {
                "other"
            };
            all.push((name, window));
        }
        all.sort_by_key(|(name, _)| *name);
        all
    }

    fn open(&mut self) -> Vec<&'static str> {
        self.windows().into_iter().map(|(name, _)| name).collect()
    }

    /// Waits until exactly these are open.
    #[track_caller]
    fn until(&mut self, wanted: &[&str]) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.executor().advance_clock(Duration::from_millis(50));
            self.cx.run_until_parked();
            let open = self.open();
            if open == wanted {
                return;
            }
            assert!(Instant::now() < until, "{open:?} in place of {wanted:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ask(&self, request: Request) {
        self.app.services.request(request);
    }

    fn open_ring(&self) {
        self.app.services.radial.open(&self.menu, None).unwrap();
    }

    fn recognize(&self) {
        let commands = &self.app.services.commands;
        commands.invoke(&Invocation::new(RECOGNIZE)).unwrap();
    }

    fn mouse(&self) -> FakePointer {
        self.app.radial.pointer().unwrap()
    }

    fn until_the_mouse_is_free(&mut self) {
        let mouse = self.mouse();
        settle(self.cx, "giving back the mouse", |_| !mouse.is_captured());
    }

    /// Escape, as this window gets it.
    fn escape_in(&mut self, name: &str) {
        let windows = self.windows();
        let (_, window) = windows.iter().find(|(it, _)| *it == name).unwrap();
        let press = |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            window.render_frame(cx);
            window.press("escape", cx);
        };
        (self.cx)
            .update_window(*window, |_, window, cx| press(window, cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Escape, as the listener of the radial menus hears it.
    fn escape_heard(&self) {
        self.app.keys.raw(Trigger::Key(Key::Escape), true);
    }
}

#[gpui_kit::test]
fn the_palette_closes_for_whatever_opens(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.ask(Request::ShowPalette);
    stage.until(&["palette"]);
    stage.open_ring();
    stage.until(&["ring"]);
    stage.app.services.radial.cancel().unwrap();
    stage.until(&[]);

    stage.ask(Request::ShowPalette);
    stage.until(&["palette"]);
    stage.ask(Request::ToggleClipboard);
    stage.until(&["clipboard"]);
    stage.ask(Request::ShowPalette);
    stage.until(&["palette"]);

    stage.recognize();
    stage.until(&["song"]);
    // The song stays beside it, below.
    stage.ask(Request::ShowPalette);
    stage.until(&["palette", "song"]);
    stage.ask(Request::ShowWindow);
    stage.until(&["main", "song"]);
    drop(gate);
}

#[gpui_kit::test]
fn cards_replace_each_other_beside_the_song(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    stage.recognize();
    stage.until(&["song"]);
    stage.ask(Request::ToggleClipboard);
    stage.until(&["clipboard", "song"]);
    stage.ask(Request::ToggleEmoji(Default::default()));
    stage.until(&["emoji", "song"]);
    // One for each press.
    stage.escape_in("emoji");
    stage.until(&["song"]);
    stage.escape_in("song");
    stage.until(&[]);
    drop(gate);
}

#[gpui_kit::test]
fn escape_closes_the_ring_and_not_the_card_below(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    stage.ask(Request::ToggleClipboard);
    stage.until(&["clipboard"]);
    let mouse = stage.app.radial.pointer().unwrap();

    // Only the window hears of it, where nobody can listen to the keyboard.
    stage.open_ring();
    stage.until(&["clipboard", "ring"]);
    stage.escape_in("clipboard");
    stage.until(&["clipboard"]);
    settle(stage.cx, "giving back the mouse", |_| !mouse.is_captured());

    // The ring hears of it first, and then the window.
    stage.open_ring();
    stage.until(&["clipboard", "ring"]);
    // The listener is there a moment after the ring.
    let until = Instant::now() + Duration::from_secs(20);
    while stage.open().contains(&"ring") {
        assert!(Instant::now() < until, "Escape was not heard");
        stage.escape_heard();
        std::thread::sleep(Duration::from_millis(5));
        stage.cx.run_until_parked();
    }
    stage.escape_in("clipboard");
    stage.until(&["clipboard"]);

    // The next press is for the card.
    stage.escape_in("clipboard");
    stage.until(&[]);
}

#[gpui_kit::test]
fn a_card_that_opens_ends_the_ring(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let mouse = stage.app.radial.pointer().unwrap();
    stage.open_ring();
    stage.until(&["ring"]);
    assert!(mouse.is_captured());
    stage.ask(Request::ToggleClipboard);
    stage.until(&["clipboard"]);
    settle(stage.cx, "giving back the mouse", |_| !mouse.is_captured());
    // Nothing of that is taken for an Escape.
    stage.escape_in("clipboard");
    stage.until(&[]);
}

#[gpui_kit::test]
fn everything_closes_when_the_screen_locks(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let gate = stage.app.songs.hold();
    let lock = stage.app.lock.clone();
    settle(stage.cx, "listening to the lock screen", |_| lock.lock());
    stage.until(&[]);

    stage.ask(Request::ShowWindow);
    stage.recognize();
    stage.until(&["main", "song"]);
    stage.ask(Request::ToggleClipboard);
    stage.until(&["clipboard", "main", "song"]);
    stage.open_ring();
    stage.until(&["clipboard", "main", "ring", "song"]);
    assert!(lock.lock());
    // The usual windows stay as they are.
    stage.until(&["main"]);
    let mouse = stage.app.radial.pointer().unwrap();
    settle(stage.cx, "giving back the mouse", |_| !mouse.is_captured());

    stage.ask(Request::ShowPalette);
    stage.until(&["main", "palette"]);
    assert!(lock.lock());
    stage.until(&["main"]);
    drop(gate);

    let folder = stage._folder;
    drop(stage.app);
    assert!(!lock.lock(), "nobody listens after the end");
    drop(folder);
}

#[test]
fn the_active_screen_is_known_where_the_desktop_tells() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let desktop = app.desktop.clone();
    assert_eq!(app.services.input.active_screen(), None, "not started");
    let backends = Backends {
        windows: Some(desktop.opener()),
        ..app.backends()
    };
    app.run(backends).unwrap();
    assert_eq!(app.services.input.active_screen(), None, "not told");
    let screen = ActiveScreen {
        name: "DP-2".into(),
        area: (0.0, 0.0, 800.0, 600.0),
    };
    desktop.be_at(Some(screen.clone()));
    assert_eq!(app.services.input.active_screen(), Some(screen));
}

/// The mouse is taken at once, and the ring appears when the desktop has said where the pointer is.
#[gpui_kit::test]
fn a_ring_that_is_on_its_way_ends_when_the_screen_locks(cx: &mut TestAppContext) {
    let mut stage = Test::new(cx);
    let (answer, wait) = flume::bounded::<()>(0);
    stage.app.radial.hold_pointer(Some(wait));
    let (lock, mouse) = (stage.app.lock.clone(), stage.mouse());
    settle(stage.cx, "listening to the lock screen", |_| lock.lock());
    // Behind that.
    stage.ask(Request::ShowWindow);
    stage.until(&["main"]);
    stage.open_ring();
    settle(stage.cx, "taking the mouse", |_| mouse.is_captured());
    let locked = Instant::now();
    assert!(lock.lock());
    stage.until_the_mouse_is_free();
    let took = locked.elapsed();
    // A ring that nobody uses gives it back by itself, but much later.
    assert!(took < Duration::from_secs(5), "after {took:?}");
    drop(answer);
    stage.until(&["main"]);
}

/// The surface that is always there, which only Wayland has.
#[cfg(target_os = "linux")]
mod host {
    use super::*;
    use deck_radial::capture::CaptureError;
    use deck_radial::{Located, Point, Rect, Screen};
    use rizzy_deck::services::ExperimentalSettings;
    use rizzy_deck::shell::overlay::host::HostView;
    use rizzy_deck::shell::{PretendLayers, show_overlay};

    /// `None` for another window.
    pub fn name(window: AnyWindowHandle, cx: &TestAppContext) -> Option<&'static str> {
        let host = window.downcast::<HostView>()?;
        let is_empty = host.read_with(cx, |host, _| host.is_empty()).ok()?;
        Some(if is_empty { "host" } else { "host with a ring" })
    }

    impl<'a> Test<'a> {
        /// With the surface that is always there, on a desktop that says where the pointer is.
        fn with_a_host(cx: &'a mut TestAppContext) -> Self {
            let mut stage = Self::new(cx);
            stage.know_the_pointer();
            stage.cx.update(|cx| {
                cx.set_global(PretendLayers);
                show_overlay(cx);
            });
            stage.until(&["host"]);
            stage
        }

        fn know_the_pointer(&self) {
            self.app.radial.put_pointer(Some(Located {
                pointer: Point::new(400.0, 300.0),
                screen: Some(Screen {
                    name: "DP-1".into(),
                    bounds: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                }),
            }));
        }
    }

    #[gpui_kit::test]
    fn a_ring_is_drawn_in_the_surface_that_is_there(cx: &mut TestAppContext) {
        let mut stage = Test::with_a_host(cx);
        for _ in 0..2 {
            stage.open_ring();
            stage.until(&["host with a ring"]);
            assert!(stage.mouse().is_captured());
            stage.app.services.radial.cancel().unwrap();
            stage.until(&["host"]);
            stage.until_the_mouse_is_free();
        }

        // The palette goes for it as ever, and it goes for the lock screen.
        stage.ask(Request::ShowPalette);
        stage.until(&["host", "palette"]);
        stage.open_ring();
        stage.until(&["host with a ring"]);
        let lock = stage.app.lock.clone();
        settle(stage.cx, "locking the screen", |_| lock.lock());
        stage.until(&["host"]);
        stage.until_the_mouse_is_free();

        // It is not one of the windows that are hidden.
        stage.ask(Request::HideAll);
        stage.until(&["host"]);
    }

    /// The desktop would keep the other card above the surface.
    #[gpui_kit::test]
    fn above_another_card_a_ring_has_its_own_window(cx: &mut TestAppContext) {
        let mut stage = Test::with_a_host(cx);
        let gate = stage.app.songs.hold();
        stage.recognize();
        stage.until(&["host", "song"]);
        stage.open_ring();
        stage.until(&["host", "ring", "song"]);
        stage.escape_in("song");
        stage.until(&["host", "song"]);
        stage.escape_in("song");
        stage.until(&["host"]);
        stage.open_ring();
        stage.until(&["host with a ring"]);
        // And a card that opens ends the ring.
        stage.ask(Request::ToggleClipboard);
        stage.until(&["clipboard", "host"]);
        drop(gate);
    }

    /// The desktop is not known to give the pointer to a surface that begins to take it.
    #[gpui_kit::test]
    fn a_ring_that_needs_the_clicks_has_its_own_window(cx: &mut TestAppContext) {
        let mut stage = Test::with_a_host(cx);
        let refused = CaptureError::NoMouse(Vec::new());
        stage.mouse().fail_with(Some(refused));
        stage.open_ring();
        stage.until(&["host", "ring"]);
        stage.app.services.radial.cancel().unwrap();
        stage.until(&["host"]);
    }

    /// As with its screen.
    #[gpui_kit::test]
    fn a_ring_ends_with_its_surface_and_the_next_one_has_a_window(cx: &mut TestAppContext) {
        let mut stage = Test::with_a_host(cx);
        stage.open_ring();
        stage.until(&["host with a ring"]);
        let (_, window) = stage.windows()[0];
        (stage.cx)
            .update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        stage.until(&[]);
        stage.until_the_mouse_is_free();
        // It works, and the surface is made anew.
        stage.open_ring();
        stage.until(&["host", "ring"]);
        stage.app.services.radial.cancel().unwrap();
        stage.until(&["host"]);
        stage.open_ring();
        stage.until(&["host with a ring"]);
    }

    #[gpui_kit::test]
    fn the_surface_can_be_switched_off(cx: &mut TestAppContext) {
        let mut stage = Test::new(cx);
        stage.know_the_pointer();
        let off = |settings: &mut ExperimentalSettings| settings.overlay_surface = false;
        stage.app.services.settings.update(off).unwrap();
        stage.cx.update(|cx| {
            cx.set_global(PretendLayers);
            show_overlay(cx);
        });
        stage.open_ring();
        stage.until(&["ring"]);
    }
}
