//! Handing a text to the application the user came from.
//!
//! The emoji picker uses it, and the clipboard history has a module of the same name and purpose
//! that was written at the same time. The two are to become one when both are merged; what is
//! public here is the whole agreement between them.
//!
//! # How a text gets into another application
//!
//! It is put on the clipboard, the previous window gets the focus back, and the paste shortcut is
//! pressed there: Ctrl+V, in a terminal Ctrl+Shift+V, and on macOS Cmd+V. After
//! [`Delivery::Paste`] the clipboard gets its old content back.
//!
//! On Wayland only the focused window may use the clipboard, except through the data control
//! protocol, which [`Paster`](super::Paster) is about. Without that protocol (GNOME) the text is
//! copied while our window still has the focus, and the old content cannot be put back.
//!
//! On the other desktops and systems the old content goes through GPUI, which cannot write everything
//! that it reads: X11 gets only text back, and files are lost on Windows and macOS. So only text comes
//! back, without the formatting it may have had, which GPUI does not read. For anything else, what was
//! picked stays on the clipboard, and the user is told. The clipboard history keeps every format and
//! will do this for the picker, too, when the two modules are one.
//!
//! Without permission to press keys the text is copied, and the user is told once.

use super::{Input, InputServiceError, Notice, Services, notify::Level};
use crate::shell::APP_ID;
use deck_core::platform::PlatformError;
use deck_core::settings::SettingKind;
use deck_core::shortcut::Shortcut;
use deck_core::{keys::Key, keys::Modifiers};
use deck_input::{FocusedWindow, InputError};
use gpui_kit::{App, AppContext as _, AsyncApp, ClipboardEntry, ClipboardItem, Global};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::time::Duration;

/// What happens to an entry that the user picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// It goes to the clipboard.
    Copy,
    /// It goes into the application the user was in. The clipboard gets its old text back.
    Paste,
    /// Both.
    #[default]
    CopyAndPaste,
}

impl Delivery {
    /// All of them, in the order of the setting.
    pub const ALL: [Self; 3] = [Self::Copy, Self::Paste, Self::CopyAndPaste];

    /// What it is called.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::CopyAndPaste => "Copy and paste",
        }
    }

    /// The choice between them in the settings.
    pub fn setting() -> SettingKind {
        SettingKind::choice([
            ("copy", Self::Copy.title()),
            ("paste", Self::Paste.title()),
            ("copy_and_paste", Self::CopyAndPaste.title()),
        ])
    }
}

/// How long the desktop gets to give the focus back, at least.
const HAND_OVER: Duration = Duration::from_millis(60);
/// How often to look whether it has.
const LOOK: Duration = Duration::from_millis(20);
/// How often to look at most, for a desktop on which no other window gets the focus.
const LOOKS: usize = 25;
/// How long clipboard managers get to look at the text before the paste shortcut.
const SETTLE: Duration = Duration::from_millis(60);
/// How long the application gets to read the clipboard before the old content comes back, where
/// nobody says when it has.
const READ: Duration = Duration::from_millis(400);

/// What the user was told already, by the titles of the notices.
#[derive(Default)]
struct Told(HashSet<&'static str>);

impl Global for Told {}

/// Hands `text` to the application the user was in before.
///
/// Call it while the popup is still open, and close the popup right after: on some desktops only
/// the focused window may copy. The rest waits until the focus has gone back.
pub fn deliver(text: impl Into<String>, delivery: Delivery, cx: &mut App) {
    let text = text.into();
    if text.is_empty() {
        return;
    }
    let services = Services::global(cx).clone();
    if delivery == Delivery::Copy {
        return copy(text, &services.input, cx);
    }
    if let Err(error) = services.input.status() {
        copy(text, &services.input, cx);
        return tell_once(
            "Copied, because pasting does not work",
            error.to_string(),
            cx,
        );
    }
    let input = services.input.clone();
    if let Some(paster) = input.paster() {
        cx.spawn(async move |cx| {
            wait_for_focus(&input, cx).await;
            let (sent, by) = (text.clone(), input.clone());
            let pasted = cx.background_executor().spawn(async move {
                if delivery == Delivery::Paste {
                    return paster(&sent, &mut || press(&by));
                }
                if let Err(error) = by.copy(&sent) {
                    log::error!("the text was not copied: {error}");
                }
                std::thread::sleep(SETTLE);
                press(&by)
            });
            if let Err(error) = pasted.await {
                // Better on the clipboard than lost.
                cx.update(|cx| not_pasted(text, &input, &error, cx));
            }
        })
        .detach();
        return;
    }

    let is_wayland = cfg!(target_os = "linux") && cx.compositor_name() == "Wayland";
    let restores = delivery == Delivery::Paste && !is_wayland;
    if delivery == Delivery::Paste && is_wayland {
        let why = "This desktop does not let an app put the clipboard back, so what you pick stays \
                   on it.";
        tell_once("Pasted through the clipboard", why.into(), cx);
    }
    let old = restores.then(|| Old::of(cx.read_from_clipboard()));
    if old == Some(Old::Lost) {
        let why = "Only text can be put back on the clipboard here. It had something else, so what \
                   you picked stays on it.";
        tell_once(NOT_RESTORED, why.into(), cx);
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    cx.spawn(async move |cx| {
        wait_for_focus(&input, cx).await;
        cx.background_executor().timer(SETTLE).await;
        let by = input.clone();
        let pressed = cx.background_executor().spawn(async move { press(&by) });
        if let Err(error) = pressed.await {
            return cx.update(|cx| not_pasted(text, &input, &error, cx));
        }
        if let Some(Old::Text(old)) = old {
            cx.background_executor().timer(READ).await;
            cx.update(|cx| {
                // Something that was copied meanwhile is newer.
                let now = cx.read_from_clipboard().and_then(|item| item.text());
                if now.as_ref() == Some(&text) {
                    cx.write_to_clipboard(ClipboardItem::new_string(old));
                }
            });
        }
    })
    .detach();
}

const NOT_RESTORED: &str = "The clipboard was not put back";

/// What was on the clipboard before a paste.
#[derive(Debug, PartialEq, Eq)]
enum Old {
    /// Text, and nothing that GPUI knows of besides.
    Text(String),
    /// Something that cannot be written as it was, such as an image or files, or that could not be
    /// read.
    Lost,
}

impl Old {
    fn of(item: Option<ClipboardItem>) -> Self {
        let Some(item) = item else { return Self::Lost };
        let is_text = |entry: &ClipboardEntry| matches!(entry, ClipboardEntry::String(_));
        match item.text() {
            Some(text) if item.entries().iter().all(is_text) => Self::Text(text),
            _ => Self::Lost,
        }
    }
}

fn copy(text: String, input: &Input, cx: &mut App) {
    if input.paster().is_none() {
        return cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
    let input = input.clone();
    cx.background_spawn(async move {
        if let Err(error) = input.copy(&text) {
            log::error!("the text was not copied: {error}");
        }
    })
    .detach();
}

fn not_pasted(text: String, input: &Input, error: &InputError, cx: &mut App) {
    copy(text, input, cx);
    let services = Services::global(cx);
    let error = super::sentence(&error.to_string());
    let body = format!("{error} It is on the clipboard now.");
    let notice = Notice::new(Level::Warning, "The text was not pasted", body);
    services.notify.show(notice.with_tag("deliver"));
}

fn tell_once(title: &'static str, why: String, cx: &mut App) {
    if cx.default_global::<Told>().0.insert(title) {
        let notice = Notice::new(Level::Info, title, why).with_tag("deliver");
        Services::global(cx).notify.show(notice);
    }
}

/// Waits until keys go to a window that is not ours.
async fn wait_for_focus(input: &Input, cx: &AsyncApp) {
    cx.background_executor().timer(HAND_OVER).await;
    for _ in 0..LOOKS {
        let has_focus = match input.focused_window() {
            Ok(Some(window)) => window.pid != Some(std::process::id()) && window.app_id != APP_ID,
            Ok(None) => false,
            // Nobody can tell.
            Err(_) => true,
        };
        if has_focus {
            return;
        }
        cx.background_executor().timer(LOOK).await;
    }
}

/// Presses the paste shortcut of the focused window, and waits until that is done.
fn press(input: &Input) -> Result<(), InputError> {
    let window = input.focused_window().ok().flatten();
    let shortcut = paste_shortcut(window.as_ref());
    let pressed = input.simulate(move |keys| keys.shortcut(shortcut));
    pressed.map_err(|error| match error {
        InputServiceError::Input(error) => error,
        InputServiceError::Service(error) => {
            PlatformError::unsupported("Pressing keys", error.to_string()).into()
        }
    })
}

/// The terminals in which Ctrl+V means something else.
const TERMINALS: [&str; 26] = [
    "alacritty",
    "com.gexperts.tilix",
    "com.mitchellh.ghostty",
    "cool-retro-term",
    "deepin-terminal",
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
    "org.gnome.console",
    "org.gnome.terminal",
    "ptyxis",
    "qterminal",
    "rio",
    "terminator",
    "tilix",
    "wezterm",
    "xfce4-terminal",
    "yakuake",
];

fn paste_shortcut(window: Option<&FocusedWindow>) -> Shortcut {
    let is_terminal = || {
        window.is_some_and(|window| {
            let names = TERMINALS
                .iter()
                .chain(&["org.wezfurlong.wezterm", "wezterm-gui"]);
            names.into_iter().any(|name| window.is_app(name))
        })
    };
    let modifiers = if cfg!(target_os = "macos") {
        Modifiers::META
    } else if cfg!(target_os = "linux") && is_terminal() {
        Modifiers::CTRL | Modifiers::SHIFT
    } else {
        Modifiers::CTRL
    };
    Shortcut::new(modifiers, Key::V)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::{Headless, settle};
    use crate::services::{Backends, Paster, ServiceError, ServiceId};
    use deck_input::SimulatedEvent;
    use gpui_kit::{ClipboardString, ExternalPaths, Image, ImageFormat, TestAppContext};
    use std::sync::{Arc, Mutex};

    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn terminals_need_shift() {
        let of = |app: &str| {
            let window = FocusedWindow {
                app_id: app.into(),
                ..FocusedWindow::default()
            };
            paste_shortcut(Some(&window)).to_string()
        };
        if cfg!(target_os = "linux") {
            assert_eq!(of("org.kde.konsole"), "Ctrl+Shift+V");
            assert_eq!(of("Alacritty"), "Ctrl+Shift+V");
            assert_eq!(of("org.mozilla.firefox"), "Ctrl+V");
            assert_eq!(paste_shortcut(None).to_string(), "Ctrl+V");
        }
    }

    #[test]
    fn the_setting_has_every_value() {
        let SettingKind::Choice { options } = Delivery::setting() else {
            panic!("it is a choice");
        };
        let stored = Delivery::ALL.map(|it| serde_json::to_value(it).unwrap());
        for ((value, label), (delivery, stored)) in
            options.iter().zip(Delivery::ALL.iter().zip(&stored))
        {
            assert_eq!(value.as_str(), stored.as_str());
            assert_eq!(label, delivery.title());
        }
        assert_eq!(options.len(), stored.len());
    }

    fn clipboard(cx: &mut TestAppContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn pressed(app: &Headless) -> Vec<SimulatedEvent> {
        app.typed.events()
    }

    /// Lets time pass for the waits of the delivery. The clipboard is GPUI's, for tests, and the
    /// keys are only written down.
    fn wait(
        cx: &mut TestAppContext,
        what: &str,
        mut done: impl FnMut(&mut TestAppContext) -> bool,
    ) {
        settle(cx, what, |cx| {
            cx.executor().advance_clock(LOOK);
            cx.run_until_parked();
            done(cx)
        });
    }

    #[gpui_kit::test]
    fn copies_or_pastes_with_the_toolkit(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        cx.update(|cx| deliver("\u{1f600}", Delivery::Copy, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("\u{1f600}"));
        assert!(pressed(&app).is_empty());

        cx.update(|cx| deliver("a", Delivery::CopyAndPaste, cx));
        wait(cx, "pasting", |_| pressed(&app).len() == 4);
        assert_eq!(clipboard(cx).as_deref(), Some("a"));
        app.typed.take();

        cx.update(|cx| deliver("b", Delivery::Paste, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("b"));
        wait(cx, "pasting", |_| pressed(&app).len() == 4);
        wait(cx, "restoring", |cx| clipboard(cx).as_deref() == Some("a"));
        assert!(!was_told(cx, NOT_RESTORED));
    }

    fn was_told(cx: &mut TestAppContext, title: &str) -> bool {
        cx.update(|cx| cx.default_global::<Told>().0.contains(title))
    }

    #[gpui_kit::test]
    fn what_cannot_be_put_back_is_not_replaced_by_nothing(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        let files = ExternalPaths(vec!["/nowhere/a.txt".into()].into());
        let mixed = ClipboardItem {
            entries: vec![
                ClipboardEntry::String(ClipboardString::new("a.txt".into())),
                ClipboardEntry::ExternalPaths(files.clone()),
            ],
        };
        let only_files = ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(files)],
        };
        for (place, old) in [ClipboardItem::new_image(&image), only_files, mixed]
            .into_iter()
            .enumerate()
        {
            cx.write_to_clipboard(old);
            app.typed.take();
            cx.update(|cx| deliver("x", Delivery::Paste, cx));
            wait(cx, "pasting", |_| pressed(&app).len() == 4);
            cx.executor().advance_clock(READ * 2);
            cx.run_until_parked();
            assert_eq!(clipboard(cx).as_deref(), Some("x"), "case {place}");
            assert!(was_told(cx, NOT_RESTORED));
        }
    }

    #[gpui_kit::test]
    fn an_empty_clipboard_is_not_called_restored(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        cx.update(|cx| deliver("x", Delivery::Paste, cx));
        wait(cx, "pasting", |_| pressed(&app).len() == 4);
        assert_eq!(clipboard(cx).as_deref(), Some("x"));
        assert!(was_told(cx, NOT_RESTORED));
        // Copying on purpose needs no words.
        cx.update(|cx| cx.default_global::<Told>().0.clear());
        cx.update(|cx| deliver("y", Delivery::CopyAndPaste, cx));
        wait(cx, "pasting", |_| pressed(&app).len() == 8);
        assert!(!was_told(cx, NOT_RESTORED));
    }

    #[gpui_kit::test]
    fn pastes_without_a_window(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let pasted = Arc::new(Mutex::new(Vec::new()));
        let list = pasted.clone();
        let open = move || {
            let list = list.clone();
            let paster: Paster = Arc::new(move |text, press| {
                press()?;
                if text == "refused" {
                    return Err(PlatformError::unsupported("Pasting", "a test").into());
                }
                list.lock().unwrap().push(text.to_owned());
                Ok(())
            });
            Ok(paster)
        };
        let backends = Backends {
            paste: Some(Arc::new(open)),
            ..app.backends()
        };
        app.run(backends).unwrap();
        app.install(cx);
        cx.update(|cx| deliver("x", Delivery::Paste, cx));
        wait(cx, "pasting", |_| *pasted.lock().unwrap() == ["x"]);
        assert_eq!(pressed(&app).len(), 4);
        assert!(app.copied.list().is_empty());

        cx.update(|cx| deliver("y", Delivery::CopyAndPaste, cx));
        wait(cx, "pasting", |_| pressed(&app).len() == 8);
        assert_eq!(app.copied.list(), ["y"]);

        // What could not be pasted is not lost.
        cx.update(|cx| deliver("refused", Delivery::Paste, cx));
        wait(cx, "copying", |_| app.copied.list() == ["y", "refused"]);
        assert_eq!(clipboard(cx), None);
    }

    #[gpui_kit::test]
    fn copies_where_no_key_can_be_pressed(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let refuse = || Err(ServiceError::unavailable(ServiceId::Input, "no permission"));
        let backends = Backends {
            input: Some(Arc::new(refuse)),
            ..app.backends()
        };
        app.run(backends).unwrap();
        app.install(cx);
        settle(cx, "refusing", |_| {
            matches!(
                app.services.input.status(),
                Err(ServiceError::Unavailable { .. })
            )
        });
        let title = "Copied, because pasting does not work";
        assert!(!was_told(cx, title));
        cx.update(|cx| deliver("c", Delivery::Paste, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("c"));
        assert!(was_told(cx, title));
        assert!(pressed(&app).is_empty());
    }
}
