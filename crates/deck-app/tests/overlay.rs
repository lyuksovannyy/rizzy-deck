//! What the windows above the others do to each other: which closes for which, and whose Escape is whose.

use deck_core::command::{Command, Invocation};
use deck_core::keys::Key;
use deck_core::shortcut::Trigger;
use deck_input::ActiveScreen;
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
            let name = if window.downcast::<OverlayView>().is_some() {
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
