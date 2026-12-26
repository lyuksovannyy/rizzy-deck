//! Handing a text, or anything else that can be copied, to the application the user was in.
//!
//! The clipboard history and the emoji picker both end with this. **The emoji picker has a module of
//! the same name and with the same interface, written at the same time; the two are to become one when
//! both are merged.** The interface is [`Delivery`] and [`deliver`], nothing more.

use super::{Clipboard, Input, Level, Notice, Notifier, Services, Shortcuts};
use crate::shell::APP_ID;
use deck_clipboard::backend::Backend;
use deck_clipboard::content::Content;
use deck_core::flume::{self, Sender};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::settings::SettingKind;
use deck_core::shortcut::Shortcut;
use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long to wait for the user to let go of the shortcut that asked for this. Its modifiers would
/// make another shortcut of the one that pastes.
const LET_GO: Duration = Duration::from_millis(1500);

/// How long the desktop gets to give the focus back, at least.
const HAND_OVER: Duration = Duration::from_millis(60);
/// How often to look whether it has, and for how long.
const LOOK: Duration = Duration::from_millis(20);
const LOOKS: usize = 25;

/// How long clipboard managers get to look at the new content before the paste shortcut, so that
/// they are not mistaken for the application that pastes.
const MANAGER_PAUSE: Duration = Duration::from_millis(60);
/// How long an application may take to read the clipboard after the paste shortcut.
const PASTE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long after that the old content comes back. Some applications ask for more than one format.
const AFTER_PASTE: Duration = Duration::from_millis(150);

/// What happens to something that the user picks from a list, such as an entry of the clipboard
/// history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// It is on the clipboard, and the user pastes it.
    Copy,
    /// It is pasted into the application the user was in, and the clipboard has what it had before.
    Paste,
    /// It is pasted, and stays on the clipboard.
    CopyAndPaste,
}

impl Delivery {
    /// Every one, in the order of the settings.
    pub const ALL: [Self; 3] = [Self::Copy, Self::Paste, Self::CopyAndPaste];

    /// What it is called.
    pub fn name(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::CopyAndPaste => "Copy and paste",
        }
    }

    /// The control for the setting "When I pick an entry".
    pub fn setting() -> SettingKind {
        SettingKind::choice([
            ("copy", Self::Copy.name()),
            ("paste", Self::Paste.name()),
            ("copy_and_paste", Self::CopyAndPaste.name()),
        ])
    }

    /// What Shift+Enter does when Enter does this: copying if this pastes, and pasting if not.
    pub fn other(self) -> Self {
        match self {
            Self::Copy => Self::CopyAndPaste,
            Self::Paste | Self::CopyAndPaste => Self::Copy,
        }
    }
}

/// Something to deliver: what makes it, on the thread that delivers, and how.
type Parcel = (
    Box<dyn FnOnce() -> Result<Content, String> + Send>,
    Delivery,
);

/// The way to the thread that delivers. There is one, because a delivery that starts before the last
/// one has brought the old content back would take that one's content for the old one.
struct Post(Sender<Parcel>);

impl Global for Post {}

impl Post {
    fn open(courier: Courier) -> std::io::Result<Self> {
        let (parcels, waiting) = flume::unbounded::<Parcel>();
        // Ends when the application drops the post.
        std::thread::Builder::new()
            .name("deliver".to_owned())
            .spawn(move || {
                for (make, delivery) in waiting {
                    match make() {
                        Ok(content) => courier.deliver(&content, delivery),
                        Err(error) => courier.notify.error("Nothing was copied", error),
                    }
                }
            })?;
        Ok(Self(parcels))
    }

    fn send(&self, make: impl FnOnce() -> Result<Content, String> + Send + 'static, how: Delivery) {
        if self.0.send((Box::new(make), how)).is_err() {
            log::error!("the thread that delivers is gone");
        }
    }
}

/// Delivers `content` to the application that has the focus once our own windows have given it back,
/// so close them first. Returns at once. Deliveries come one after the other.
///
/// Where pasting is impossible, the content is copied, and the user is told so once.
pub fn deliver(content: impl Into<Content>, delivery: Delivery, cx: &mut App) {
    let content = content.into();
    deliver_made(move || Ok(content), delivery, cx);
}

/// [`deliver`] for content that takes a while to make, such as reading it from the disk.
pub(super) fn deliver_made(
    make: impl FnOnce() -> Result<Content, String> + Send + 'static,
    delivery: Delivery,
    cx: &mut App,
) {
    if !cx.has_global::<Post>() {
        let services = Services::global(cx);
        let courier = Courier {
            input: services.input.clone(),
            clipboard: services.clipboard.clone(),
            shortcuts: services.shortcuts.clone(),
            notify: services.notify.clone(),
            told: AtomicBool::new(false),
        };
        match Post::open(courier) {
            Ok(post) => cx.set_global(post),
            Err(error) => return services.notify.error("Nothing was copied", error),
        }
    }
    cx.global::<Post>().send(make, delivery);
}

/// What the thread that delivers works with.
struct Courier {
    input: Input,
    clipboard: Clipboard,
    shortcuts: Shortcuts,
    notify: Notifier,
    /// Whether the user was told that pasting does not work here. Once in a run is enough.
    told: AtomicBool,
}

impl Courier {
    fn deliver(&self, content: &Content, delivery: Delivery) {
        let result = match delivery {
            Delivery::Copy => self.copy(content),
            Delivery::Paste | Delivery::CopyAndPaste => match self.can_paste() {
                Ok(backend) => self.paste(content, delivery, &*backend),
                Err(why) => self.copy_instead(content, &why),
            },
        };
        if let Err(error) = result {
            self.notify.error("Nothing was copied", error);
        }
    }

    fn copy(&self, content: &Content) -> Result<(), String> {
        if let Ok(backend) = self.clipboard.backend() {
            let set = backend.set(content, false);
            return set.map(|_| ()).map_err(|error| error.to_string());
        }
        // Without access to the clipboard from the background there is still the way for texts.
        let text = content.plain_text().ok_or(
            "this desktop lets the application copy only text while it is in the background",
        )?;
        self.input.copy(&text).map_err(|error| error.to_string())
    }

    /// Copies because pasting does not work, and says so the first time.
    fn copy_instead(&self, content: &Content, why: &str) -> Result<(), String> {
        self.copy(content)?;
        if !self.told.swap(true, Ordering::Relaxed) {
            let body = format!(
                "It is on the clipboard: press {} where you want it. {}",
                paste_keys(false),
                super::sentence(why)
            );
            let notice = Notice::new(Level::Warning, "Copied, not pasted", body);
            self.notify.show(notice.with_tag("deliver"));
        }
        Ok(())
    }

    /// The clipboard to paste through, or why that does not work.
    fn can_paste(&self) -> Result<Arc<dyn Backend>, String> {
        self.input.status().map_err(|error| error.to_string())?;
        let backend = self.clipboard.backend();
        let backend = backend.map_err(|error| error.to_string())?;
        if !self.shortcuts.wait_until_released(LET_GO) {
            log::debug!("the keys of a shortcut are still down");
        }
        if self.wait_for_focus() {
            Ok(backend)
        } else {
            Err("no other window has the keyboard".to_owned())
        }
    }

    /// Waits until keys go to a window that is not ours, or for as long as that usually takes. False
    /// if they still go to ours.
    fn wait_for_focus(&self) -> bool {
        // Not all watchers notice our windows without a frame, so the window that had the focus
        // before may be the focused one all the time. That it has the keyboard again takes a moment
        // even so.
        std::thread::sleep(HAND_OVER);
        let mut is_ours = false;
        for _ in 0..LOOKS {
            match self.input.focused_window() {
                // Nobody can tell.
                Err(_) => return true,
                Ok(Some(window)) => {
                    is_ours = window.pid == Some(std::process::id()) || window.app_id == APP_ID;
                    if !is_ours {
                        return true;
                    }
                }
                Ok(None) => is_ours = false,
            }
            std::thread::sleep(LOOK);
        }
        !is_ours
    }

    fn paste(
        &self,
        content: &Content,
        delivery: Delivery,
        backend: &dyn Backend,
    ) -> Result<(), String> {
        // `None` if the new content is to stay.
        let old = (delivery == Delivery::Paste).then(|| backend.current());
        // What was not read whole cannot be brought back: better the new content than half of the
        // old one, or nothing.
        let (old, is_lost) = match old {
            Some(Ok(old)) if old.is_whole() => (Some(old), false),
            Some(_) => (None, true),
            None => (None, false),
        };
        let put = backend
            .set(content, old.is_some())
            .map_err(|error| error.to_string())?;
        std::thread::sleep(MANAGER_PAUSE);

        let is_terminal = matches!(
            self.input.focused_window(),
            Ok(Some(window)) if TERMINALS.iter().any(|name| window.is_app(name))
        );
        let keys = paste_keys(is_terminal);
        let since = Instant::now();
        if let Err(error) = self.input.simulate(move |input| input.shortcut(keys)) {
            // It has to be there for the user to paste, and not as something that passes.
            return self.copy_instead(content, &error.to_string());
        }
        if is_lost {
            let body = "What was on it cannot be copied whole, so what you pasted stays there.";
            let notice = Notice::new(Level::Info, "The clipboard was not brought back", body);
            self.notify.show(notice.with_tag("deliver-lost"));
        }
        let Some(old) = old else {
            return Ok(());
        };
        if !backend.wait_until_read(since, PASTE_TIMEOUT) {
            log::debug!("no application read the clipboard after the paste shortcut");
        }
        std::thread::sleep(AFTER_PASTE);
        // What was copied meanwhile is newer than the old content.
        if backend.has(put) {
            backend
                .set(&old.content, old.sensitive)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

/// Terminals, where Ctrl+V is something else.
const TERMINALS: [&str; 27] = [
    "alacritty",
    "blackbox",
    "com.system76.CosmicTerm",
    "console",
    "contour",
    "cool-retro-term",
    "deepin-terminal",
    "dev.warp.Warp",
    "foot",
    "footclient",
    "ghostty",
    "gnome-terminal",
    "gnome-terminal-server",
    "guake",
    "kgx",
    "kitty",
    "konsole",
    "lxterminal",
    "mate-terminal",
    "ptyxis",
    "qterminal",
    "rio",
    "terminator",
    "tilix",
    "wezterm-gui",
    "xfce4-terminal",
    "yakuake",
];

/// What pastes: Ctrl+V, Ctrl+Shift+V in terminals on Linux, Cmd+V on macOS. The terminals of Windows
/// take Ctrl+V.
fn paste_keys(in_terminal: bool) -> Shortcut {
    let modifiers = match Platform::current() {
        Platform::MacOs => Modifiers::META,
        Platform::Linux if in_terminal => Modifiers::CTRL | Modifiers::SHIFT,
        Platform::Linux | Platform::Windows => Modifiers::CTRL,
    };
    Shortcut::new(modifiers, Key::V)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::Headless;
    use deck_clipboard::content::{HTML, KDE_SECRET};
    use deck_input::SimulatedEvent;

    fn courier(app: &Headless) -> Courier {
        Courier {
            input: app.services.input.clone(),
            clipboard: app.services.clipboard.clone(),
            shortcuts: app.services.shortcuts.clone(),
            notify: app.services.notify.clone(),
            told: AtomicBool::new(false),
        }
    }

    fn start() -> (tempfile::TempDir, Headless) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        (folder, app)
    }

    /// An application that pastes as soon as the keys are pressed. Returns what it got.
    fn application(app: &Headless) -> std::thread::JoinHandle<Content> {
        let (typed, clipboard) = (app.typed.clone(), app.clipboard.clone());
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while typed.events().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            clipboard.paste()
        })
    }

    fn pressed(app: &Headless) -> Vec<Key> {
        let events = app.typed.take().into_iter();
        events
            .filter_map(|event| match event {
                SimulatedEvent::Key(key, true) => Some(key),
                _ => None,
            })
            .collect()
    }

    fn notices(app: &Headless) -> usize {
        let requests = app.requests.try_iter();
        requests
            .filter(|request| matches!(request, crate::services::Request::Notify(_)))
            .count()
    }

    #[test]
    fn copying_presses_nothing() {
        let (_folder, app) = start();
        courier(&app).deliver(&Content::text("hi"), Delivery::Copy);
        assert_eq!(app.clipboard.paste(), Content::text("hi"));
        assert_eq!(pressed(&app), []);
    }

    #[test]
    fn pasting_brings_the_old_content_back() {
        let (_folder, app) = start();
        let old = Content::text("old").with(HTML, *b"<b>old</b>");
        app.clipboard.copy(old.clone());
        let application = application(&app);
        courier(&app).deliver(&Content::text("new"), Delivery::Paste);
        assert_eq!(application.join().unwrap(), Content::text("new"));
        assert!(pressed(&app).contains(&Key::V));
        assert_eq!(app.clipboard.paste(), old);
        let passing: Vec<bool> = app.clipboard.puts().iter().map(|put| put.passing).collect();
        assert_eq!(passing, [true, false]);
    }

    #[test]
    fn deliveries_that_overlap_paste_what_they_were_given() {
        let (_folder, app) = start();
        app.clipboard.copy(Content::text("mine"));
        let post = Post::open(courier(&app)).unwrap();
        // An application that reads the clipboard some time after each Ctrl+V.
        let (typed, clipboard) = (app.typed.clone(), app.clipboard.clone());
        let application = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            let mut pasted = Vec::new();
            while pasted.len() < 3 && Instant::now() < until {
                let events = typed.take();
                if events.contains(&SimulatedEvent::Key(Key::V, true)) {
                    std::thread::sleep(Duration::from_millis(40));
                    pasted.push(clipboard.paste().plain_text().unwrap_or_default());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            pasted
        });
        post.send(|| Ok(Content::text("one")), Delivery::Paste);
        std::thread::sleep(Duration::from_millis(150));
        post.send(|| Ok(Content::text("two")), Delivery::Paste);
        post.send(|| Ok(Content::text("three")), Delivery::Paste);
        assert_eq!(application.join().unwrap(), ["one", "two", "three"]);
        let until = Instant::now() + Duration::from_secs(10);
        while app.clipboard.puts().len() < 6 {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.clipboard.paste(), Content::text("mine"));
    }

    #[test]
    fn a_clipboard_that_was_not_read_whole_is_not_replaced_by_a_part_of_it() {
        let (_folder, app) = start();
        for old in [Content::new(), Content::text("a table")] {
            app.clipboard.copy(old);
            app.clipboard.hold_back(&["application/x-a-table"]);
            notices(&app);
            courier(&app).deliver(&Content::text("new"), Delivery::Paste);
            assert!(pressed(&app).contains(&Key::V));
            assert_eq!(app.clipboard.paste(), Content::text("new"));
            assert!(!app.clipboard.puts().last().unwrap().passing);
            assert_eq!(notices(&app), 1);
        }
        // Another spelling of a format that was read is no loss.
        app.clipboard.copy(Content::text("old"));
        app.clipboard.hold_back(&["STRING"]);
        courier(&app).deliver(&Content::text("new"), Delivery::Paste);
        assert_eq!(app.clipboard.paste(), Content::text("old"));
    }

    #[test]
    fn an_old_secret_is_still_a_secret_when_it_is_back() {
        let (_folder, app) = start();
        let secret = Content::text("x").with(KDE_SECRET, *b"secret");
        let selection = deck_clipboard::backend::Selection::Clipboard;
        app.clipboard.copy_as(secret, true, None, selection);
        courier(&app).deliver(&Content::text("new"), Delivery::Paste);
        assert!(app.clipboard.puts()[1].passing);
    }

    #[test]
    fn copy_and_paste_leaves_it_there() {
        let (_folder, app) = start();
        app.clipboard.copy(Content::text("old"));
        courier(&app).deliver(&Content::text("new"), Delivery::CopyAndPaste);
        assert!(pressed(&app).contains(&Key::V));
        assert_eq!(app.clipboard.paste(), Content::text("new"));
        assert!(!app.clipboard.puts()[0].passing);
    }

    #[test]
    fn without_simulated_keys_it_is_copied_and_that_is_said_once() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        backends.input = None;
        app.run(backends).unwrap();
        let courier = courier(&app);
        notices(&app);
        for text in ["one", "two"] {
            courier.deliver(&Content::text(text), Delivery::Paste);
            assert_eq!(app.clipboard.paste(), Content::text(text));
        }
        assert!(app.clipboard.puts().iter().all(|put| !put.passing));
        assert_eq!(notices(&app), 1);
    }

    #[test]
    fn keys_that_fail_leave_it_copied() {
        let (_folder, app) = start();
        app.clipboard.copy(Content::text("old"));
        app.typed.fail_on(Some(SimulatedEvent::Key(Key::V, true)));
        courier(&app).deliver(&Content::text("new"), Delivery::Paste);
        assert_eq!(app.clipboard.paste(), Content::text("new"));
        assert!(!app.clipboard.puts().last().unwrap().passing);
    }

    #[test]
    fn without_a_clipboard_texts_still_go_out() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let mut backends = app.backends();
        backends.clipboard_history = None;
        app.run(backends).unwrap();
        courier(&app).deliver(&Content::text("hi"), Delivery::Paste);
        assert_eq!(app.copied.list(), ["hi"]);
    }

    #[test]
    fn nothing_is_pressed_before_the_shortcut_is_let_go() {
        let (_folder, app) = start();
        let binding = "command:clipboard.paste.1";
        app.services
            .shortcuts
            .bind(
                &"clipboard.paste.1".into(),
                Some("Ctrl+Alt+1".parse().unwrap()),
                crate::services::OnConflict::Refuse,
            )
            .unwrap();
        assert!((app.keys).wait_for(|bound| bound.iter().any(|spec| spec.id == binding)));
        app.keys.press(binding);
        let shortcuts = &app.services.shortcuts;
        let until = Instant::now() + Duration::from_secs(10);
        while shortcuts.wait_until_released(Duration::ZERO) {
            assert!(Instant::now() < until);
        }
        std::thread::scope(|scope| {
            scope.spawn(|| courier(&app).deliver(&Content::text("new"), Delivery::CopyAndPaste));
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(app.typed.events(), []);
            app.keys.release(binding);
        });
        assert!(pressed(&app).contains(&Key::V));
    }

    #[test]
    fn keys_of_a_macro_are_waited_for_and_gone_bindings_are_not() {
        let (_folder, app) = start();
        let shortcuts = &app.services.shortcuts;
        let owner = shortcuts.owner("macros-test");
        let is_bound = |id: &'static str| {
            (app.keys).wait_for(move |bound| bound.iter().any(|spec| spec.id == id))
        };
        let until_held = |held: bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while shortcuts.wait_until_released(Duration::ZERO) == held {
                assert!(Instant::now() < until, "{held}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        owner
            .register("a", "Ctrl+Alt+F9".parse().unwrap(), "A")
            .unwrap();
        owner.register("b", "F10".parse().unwrap(), "B").unwrap();
        assert!(is_bound("macros-test:a") && is_bound("macros-test:b"));
        app.keys.press("macros-test:a");
        until_held(true);
        app.keys.release("macros-test:a");
        until_held(false);

        // The key alone changes no shortcut.
        app.keys.press("macros-test:b");
        assert_eq!(owner.events().iter().take(3).count(), 3);
        assert!(shortcuts.wait_until_released(Duration::ZERO));

        // It gets other keys while it is down, and the release is never reported.
        app.keys.press("macros-test:a");
        until_held(true);
        owner
            .register("a", "Ctrl+Alt+F11".parse().unwrap(), "A")
            .unwrap();
        until_held(false);
    }

    #[test]
    fn terminals_paste_with_shift() {
        let keys = paste_keys(true);
        assert_eq!(
            keys.modifiers.contains(Modifiers::SHIFT),
            Platform::current() == Platform::Linux
        );
        assert!(!paste_keys(false).modifiers.contains(Modifiers::SHIFT));
    }
}
