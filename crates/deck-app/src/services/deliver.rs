//! Handing a text, or anything else that can be copied, to the application the user was in.
//!
//! The clipboard history and the emoji picker both end with this. It is put on the clipboard, the
//! previous window gets the focus back, and the paste shortcut is pressed there: Ctrl+V, in a terminal
//! Ctrl+Shift+V, and on macOS Cmd+V. After [`Delivery::Paste`] the clipboard gets its old content back.
//!
//! There are two ways to the clipboard:
//!
//! - **Its own thread**, wherever an application may use the clipboard from the background: Windows,
//!   macOS, X11, and Wayland with data control. That is the back end of the clipboard history, which
//!   brings every format back and knows when the text was read.
//! - **The toolkit**, where that does not work, as on GNOME. There only the focused window may copy, so
//!   the text is copied before our window closes. Only a plain text can be brought back, and on Wayland
//!   nothing at all; the user is told once.
//!
//! Without permission to press keys the content is copied, and the user is told once.

use super::fix_layout::{LateCopy, Selection, TAG};
use super::input::{Focus, HAND_OVER, LOOK, LOOKS};
use super::layouts::Fixing;
use super::state::lock;
use super::{
    Clipboard, Input, InputServiceError, Layouts, Level, Notice, Notifier, Request, Services,
    Shortcuts, Typed, sentence,
};
use deck_clipboard::backend::{Backend, Current};
use deck_clipboard::content::Content;
use deck_core::flume::{self, Sender};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::settings::{SettingKind, SettingsStore};
use deck_core::shortcut::Shortcut;
use deck_input::FocusedWindow;
use deck_layout::LayoutId;
use deck_palette::item::FixedText;
use gpui_kit::{App, ClipboardEntry, ClipboardItem, Global, Task};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long to wait for the user to let go of the shortcut that asked for this. Its modifiers would
/// make another shortcut of the one that pastes.
pub(super) const LET_GO: Duration = Duration::from_millis(1500);

/// How long clipboard managers get to look at the new content before the paste shortcut, so that
/// they are not mistaken for the application that pastes.
pub(super) const MANAGER_PAUSE: Duration = Duration::from_millis(60);
/// How long an application may take to read the clipboard after the paste shortcut.
pub(super) const PASTE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long after that the old content comes back. Some applications ask for more than one format.
pub(super) const AFTER_PASTE: Duration = Duration::from_millis(150);
/// How long an application gets to read the clipboard before the old content comes back, where nobody
/// says when it has.
const READ: Duration = Duration::from_millis(400);

/// What happens to something that the user picks from a list, such as an entry of the clipboard
/// history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// It is on the clipboard, and the user pastes it.
    Copy,
    /// It is pasted into the application the user was in, and the clipboard has what it had before.
    Paste,
    /// It is pasted, and stays on the clipboard.
    #[default]
    CopyAndPaste,
}

impl Delivery {
    /// Every one, in the order of the settings.
    pub const ALL: [Self; 3] = [Self::Copy, Self::Paste, Self::CopyAndPaste];

    /// What it is called.
    pub const fn name(self) -> &'static str {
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
pub(super) struct Parcel {
    make: Box<dyn FnOnce() -> Result<Content, String> + Send>,
    delivery: Delivery,
    /// The keyboard layout to switch to once it is delivered.
    layout: Option<LayoutId>,
    /// Hears of it once it is where it was wanted, or at least on the clipboard, and not if it failed.
    done: Option<Done>,
}

pub(super) type Done = Box<dyn FnOnce() + Send>;

/// What the thread that delivers does.
pub(super) enum Job {
    Deliver(Parcel),
    /// Fixes the keyboard layout of what was just typed, or else of the selected text.
    Fix(Fixing, Typed),
    /// Puts what the user chose in the place of a selection.
    Replace(Selection, FixedText),
}

/// The way to the thread that delivers. There is one, because a delivery that starts before the last
/// one has brought the old content back would take that one's content for the old one.
pub(super) struct Post {
    jobs: Sender<Job>,
    courier: Arc<Courier>,
}

impl Global for Post {}

impl Post {
    fn open(courier: Courier) -> std::io::Result<Self> {
        let (jobs, waiting) = flume::unbounded::<Job>();
        let courier = Arc::new(courier);
        let carrier = courier.clone();
        // Ends when the application drops the post.
        std::thread::Builder::new()
            .name("deliver".to_owned())
            .spawn(move || {
                for job in &waiting {
                    match job {
                        Job::Deliver(parcel) => carrier.carry(parcel),
                        Job::Fix(fixing, typed) => carrier.fix(fixing, typed),
                        Job::Replace(selection, fixed) => carrier.replace(&selection, fixed),
                    }
                    carrier.wait_for_late_copy(|| !waiting.is_empty());
                }
            })?;
        Ok(Self { jobs, courier })
    }

    pub(super) fn send(&self, job: Job) {
        if self.jobs.send(job).is_err() {
            log::error!("the thread that delivers is gone");
        }
    }
}

/// The way to the thread that delivers, which starts with the first use.
pub(super) fn post(cx: &mut App) -> std::io::Result<&Post> {
    if !cx.has_global::<Post>() {
        let post = Post::open(Courier::new(Services::global(cx)))?;
        cx.set_global(post);
    }
    Ok(cx.global::<Post>())
}

/// Delivers `content` to the application that has the focus once our own windows have given it back,
/// so close them right after. Not before: on some desktops only the focused window may copy. Returns
/// at once. Deliveries come one after the other.
///
/// Where pasting is impossible, the content is copied, and the user is told so once.
pub fn deliver(content: impl Into<Content>, delivery: Delivery, cx: &mut App) {
    let content = content.into();
    // An empty text has a format, but nothing in it.
    if content
        .formats()
        .iter()
        .all(|format| format.data.is_empty())
    {
        return;
    }
    deliver_made(move || Ok(content), delivery, None, cx);
}

/// [`deliver`] for a text whose keyboard layout was fixed. Then it switches to this layout, while the
/// application that got the text has the keyboard: some desktops have a layout for each window.
pub(crate) fn deliver_fixed(
    text: String,
    layout: Option<LayoutId>,
    delivery: Delivery,
    cx: &mut App,
) {
    let parcel = Parcel {
        make: Box::new(move || Ok(Content::text(text))),
        delivery,
        layout,
        done: None,
    };
    send(parcel, cx);
}

/// [`deliver`] for content that takes a while to make, such as reading it from the disk.
pub(super) fn deliver_made(
    make: impl FnOnce() -> Result<Content, String> + Send + 'static,
    delivery: Delivery,
    done: Option<Done>,
    cx: &mut App,
) {
    let parcel = Parcel {
        make: Box::new(make),
        delivery,
        layout: None,
        done,
    };
    send(parcel, cx);
}

fn send(parcel: Parcel, cx: &mut App) {
    let post = match post(cx) {
        Ok(post) => post,
        Err(error) => {
            return (Services::global(cx).notify).error("Nothing was copied", error);
        }
    };
    if post.courier.clipboard.backend().is_ok() {
        return post.send(Job::Deliver(parcel));
    }
    // Rare, and it has to be done before the window is gone.
    let courier = post.courier.clone();
    let Parcel {
        make,
        delivery,
        layout,
        done,
    } = parcel;
    match make() {
        Ok(content) => match content.plain_text() {
            Some(text) => {
                let delivered = with_toolkit(text, delivery, courier.clone(), cx);
                // It was copied at once, and nothing says whether that worked.
                if let Some(done) = done {
                    done();
                }
                let Some(layout) = layout else {
                    return delivered.detach();
                };
                cx.spawn(async move |cx| {
                    delivered.await;
                    // Nobody says when it was read.
                    cx.background_executor().timer(READ).await;
                    let switch = async move { courier.switch_to(&layout) };
                    cx.background_executor().spawn(switch).await;
                })
                .detach();
            }
            None => courier.notify.error("Nothing was copied", ONLY_TEXT),
        },
        Err(error) => courier.notify.error("Nothing was copied", error),
    }
}

/// Delivers a text where only the focused window may use the clipboard. The task goes on until the old
/// content is back.
fn with_toolkit(text: String, delivery: Delivery, courier: Arc<Courier>, cx: &mut App) -> Task<()> {
    let pastes = delivery != Delivery::Copy;
    let cannot = courier.input.status().err().filter(|_| pastes);
    let restores = delivery == Delivery::Paste && cannot.is_none();
    // Without the focus it cannot be written once more there.
    let is_wayland = cfg!(target_os = "linux") && cx.compositor_name() == "Wayland";
    let old = restores.then(|| match is_wayland {
        true => Old::Lost,
        false => Old::of(cx.read_from_clipboard()),
    });
    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    if let Some(error) = cannot {
        courier.tell_copied(&error.to_string());
        return Task::ready(());
    }
    if !pastes {
        return Task::ready(());
    }
    if old == Some(Old::Lost) {
        courier.tell_lost(match is_wayland {
            true => {
                "This desktop does not let an app bring it back, so what you pasted stays there."
            }
            false => {
                "Only text can be brought back here. It had something else, so what you pasted \
                 stays there."
            }
        });
    }
    cx.spawn(async move |cx| {
        let pressed = cx.background_executor().spawn(async move {
            let pressed = courier.wait_for_window().and_then(|()| {
                std::thread::sleep(MANAGER_PAUSE);
                courier.press().map_err(|error| error.to_string())
            });
            if let Err(why) = &pressed {
                courier.tell_copied(why);
            }
            pressed.is_ok()
        });
        if !pressed.await {
            return;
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
}

/// What the toolkit found on the clipboard before a paste.
#[derive(Debug, PartialEq, Eq)]
enum Old {
    /// Text, and nothing that GPUI knows of besides.
    Text(String),
    /// Something that GPUI cannot write as it was, such as an image or files, or that could not be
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

const ONLY_TEXT: &str =
    "this desktop lets the application copy only text while it is in the background";
const COPIED: &str = "Copied, not pasted";
const LOST: &str = "The clipboard was not brought back";

/// What the thread that delivers works with.
pub(super) struct Courier {
    pub input: Input,
    pub clipboard: Clipboard,
    pub layouts: Layouts,
    pub settings: SettingsStore,
    pub notify: Notifier,
    pub requests: Sender<Request>,
    shortcuts: Shortcuts,
    /// What the user was told about how it goes here, by the title. Once in a run is enough.
    told: Mutex<HashSet<&'static str>>,
    /// A copy that did not come in time.
    pub late: Mutex<Option<LateCopy>>,
}

impl Courier {
    pub fn new(services: &Services) -> Self {
        Self {
            input: services.input.clone(),
            clipboard: services.clipboard.clone(),
            layouts: services.layouts.clone(),
            settings: services.settings.clone(),
            notify: services.notify.clone(),
            requests: services.requests(),
            shortcuts: services.shortcuts.clone(),
            told: Mutex::default(),
            late: Mutex::default(),
        }
    }

    fn carry(&self, parcel: Parcel) {
        match (parcel.make)() {
            Ok(content) => {
                let is_delivered = self.deliver(&content, parcel.delivery);
                if let Some(layout) = parcel.layout.filter(|_| is_delivered) {
                    self.switch_to(&layout);
                }
                if let Some(done) = parcel.done.filter(|_| is_delivered) {
                    done();
                }
            }
            Err(error) => self.notify.error("Nothing was copied", error),
        }
    }

    /// Whether the content is where it was wanted, or at least on the clipboard.
    fn deliver(&self, content: &Content, delivery: Delivery) -> bool {
        let result = match delivery {
            Delivery::Copy => self.copy(content),
            Delivery::Paste | Delivery::CopyAndPaste => match self.can_paste() {
                Ok(backend) => self.paste(content, delivery, &*backend),
                Err(why) => self.copy_instead(content, &why),
            },
        };
        result
            .map_err(|error| self.notify.error("Nothing was copied", error))
            .is_ok()
    }

    /// Switches the keyboard layout of the window that a text was for. The user is told if that fails:
    /// what they type next would come out wrong again.
    pub fn switch_to(&self, layout: &LayoutId) {
        if !self.wait_for_focus() {
            log::debug!("the layout is switched although no other window has the keyboard");
        }
        let Err(failed) = self.layouts.switch_to(layout) else {
            return;
        };
        let title = match failed.active {
            Some(active) => {
                format!("The text is fixed, but the keyboard layout is still {active}")
            }
            None => "The text is fixed, but the keyboard layout was not switched".to_owned(),
        };
        let body = sentence(&failed.error.to_string());
        let notice = Notice::new(Level::Warning, title, body);
        self.notify.show(notice.with_tag(TAG));
    }

    pub fn copy(&self, content: &Content) -> Result<(), String> {
        if let Ok(backend) = self.clipboard.backend() {
            let set = backend.set(content, false);
            return set.map(|_| ()).map_err(|error| error.to_string());
        }
        // Without access to the clipboard from the background there is still the way for texts.
        let text = content.plain_text().ok_or(ONLY_TEXT)?;
        self.input.copy(&text).map_err(|error| error.to_string())
    }

    /// Copies because pasting does not work, and says so the first time.
    fn copy_instead(&self, content: &Content, why: &str) -> Result<(), String> {
        self.copy(content)?;
        self.tell_copied(why);
        Ok(())
    }

    fn tell_copied(&self, why: &str) {
        let body = format!(
            "It is on the clipboard: press {} where you want it. {}",
            paste_keys(false),
            sentence(why)
        );
        self.tell_once(COPIED, Notice::new(Level::Warning, COPIED, body));
    }

    fn tell_lost(&self, why: &str) {
        self.tell_once(LOST, Notice::new(Level::Info, LOST, why));
    }

    pub fn tell_once(&self, title: &'static str, notice: Notice) {
        if lock(&self.told).insert(title) {
            self.notify.show(notice.with_tag(title));
        }
    }

    /// The clipboard to paste through, or why that does not work.
    fn can_paste(&self) -> Result<Arc<dyn Backend>, String> {
        self.input.status().map_err(|error| error.to_string())?;
        let backend = self.clipboard.backend();
        let backend = backend.map_err(|error| error.to_string())?;
        self.wait_for_window().map(|()| backend)
    }

    /// Waits until keys may be pressed, and go to another application.
    fn wait_for_window(&self) -> Result<(), String> {
        // The first keys of a run can take a moment. It must not pass between the new content and the
        // paste shortcut, nor between that and a look at whose window it goes to.
        self.input
            .simulate(|input| input.prepare(paste_keys(false)))
            .map_err(|error| error.to_string())?;
        self.wait_for_others()
    }

    /// Waits until the user has let go of the shortcut that asked for this, and another application has
    /// the keyboard.
    pub fn wait_for_others(&self) -> Result<(), String> {
        if !self.shortcuts.wait_until_released(LET_GO) {
            log::debug!("the keys of a shortcut are still down");
        }
        if self.wait_for_focus() {
            Ok(())
        } else {
            Err("no other window has the keyboard".to_owned())
        }
    }

    /// Waits until keys go to a window that is not ours, or for as long as that usually takes. False
    /// if they still go to ours.
    fn wait_for_focus(&self) -> bool {
        std::thread::sleep(HAND_OVER);
        let mut focus = self.input.focus();
        for _ in 0..LOOKS {
            if focus.is_settled() {
                break;
            }
            std::thread::sleep(LOOK);
            focus = self.input.focus();
        }
        focus != Focus::Ours
    }

    /// Presses the paste shortcut of the focused window, and waits until that is done.
    fn press(&self) -> Result<(), InputServiceError> {
        let window = self.input.focused_window().ok().flatten();
        let keys = paste_keys(window.as_ref().is_some_and(is_terminal));
        self.input.simulate(move |input| input.shortcut(keys))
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

        let since = Instant::now();
        if let Err(error) = self.press() {
            // It has to be there for the user to paste, and not as something that passes.
            return self.copy_instead(content, &error.to_string());
        }
        if is_lost {
            self.tell_lost(
                "What was on it cannot be copied whole, so what you pasted stays there.",
            );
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
            self.bring_back(backend, &old);
        }
        Ok(())
    }

    /// Puts what was on the clipboard before there again, or says that it is lost.
    pub fn bring_back(&self, backend: &dyn Backend, old: &Current) {
        if let Err(error) = backend.set(&old.content, old.sensitive) {
            log::warn!("the old clipboard was not put back: {error}");
            // Every time: the user counts on what was copied before.
            let body = format!("What you had copied before could not be put back: {error}.");
            self.notify
                .show(Notice::new(Level::Warning, LOST, body).with_tag(LOST));
        }
    }
}

/// Terminals, where Ctrl+V is something else.
const TERMINALS: [&str; 29] = [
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
    "org.gnome.terminal",
    "ptyxis",
    "qterminal",
    "rio",
    "terminator",
    "tilix",
    "wezterm",
    "wezterm-gui",
    "xfce4-terminal",
    "yakuake",
];

/// More terminals, which paste in other ways or on other systems. The first ones of Windows are window
/// classes.
const MORE_TERMINALS: [&str; 40] = [
    "ConsoleWindowClass",
    "CASCADIA_HOSTING_WINDOW_CLASS",
    "WindowsTerminal",
    "OpenConsole",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "wsl",
    "mintty",
    "putty",
    "ConEmu",
    "ConEmu64",
    "ConEmuC64",
    "MobaXterm",
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "iTerm2",
    "dev.warp.Warp-Stable",
    "warp",
    "hyper",
    "tabby",
    "waveterm",
    "terminal",
    "xterm",
    "uxterm",
    "urxvt",
    "urxvtd",
    "rxvt",
    "mlterm",
    "eterm",
    "aterm",
    "st",
    "st-256color",
    "terminology",
    "tilda",
    "sakura",
    "termite",
    "roxterm",
    "pantheon-terminal",
];

/// Whether the copy shortcut could stop a program there, if nothing is selected.
pub(super) fn stops_programs(window: &FocusedWindow) -> bool {
    is_terminal(window) || MORE_TERMINALS.iter().any(|name| window.is_app(name))
}

/// By its name or the last part of its id.
pub(super) fn is_terminal(window: &FocusedWindow) -> bool {
    TERMINALS.iter().any(|name| window.is_app(name))
}

/// What pastes: Ctrl+V, Ctrl+Shift+V in terminals on Linux, Cmd+V on macOS. The terminals of Windows
/// take Ctrl+V.
pub(super) fn paste_keys(in_terminal: bool) -> Shortcut {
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
    use crate::services::headless::{Headless, settle};
    use crate::services::{Backends, ServiceError, ServiceId};
    use deck_clipboard::content::{HTML, KDE_SECRET};
    use deck_core::keys::MouseButton;
    use deck_input::{InputError, Point, Rect, SimulatedEvent, Simulator};
    use gpui_kit::{ClipboardString, ExternalPaths, Image, ImageFormat, TestAppContext};

    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn courier(app: &Headless) -> Courier {
        Courier::new(&app.services)
    }

    fn parcel(text: &'static str, layout: Option<LayoutId>) -> Job {
        Job::Deliver(Parcel {
            make: Box::new(move || Ok(Content::text(text))),
            delivery: Delivery::Paste,
            layout,
            done: None,
        })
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

    /// A keyboard that writes down what was on the clipboard when it was made ready, and refuses if
    /// asked to.
    struct Slow {
        typed: deck_input::Recorder,
        clipboard: deck_clipboard::backend::fake::Fake,
        found: Arc<Mutex<Vec<Content>>>,
        refuses: bool,
    }

    impl deck_input::Backend for Slow {
        fn name(&self) -> &'static str {
            "slow"
        }
        fn prepare(&mut self, _: Shortcut) -> Result<(), InputError> {
            lock(&self.found).push(self.clipboard.paste());
            match self.refuses {
                true => Err(InputError::NoDisplay),
                false => Ok(()),
            }
        }
        fn key(&mut self, key: Key, down: bool) -> Result<(), InputError> {
            self.typed.key(key, down)
        }
        fn button(&mut self, button: MouseButton, down: bool) -> Result<(), InputError> {
            self.typed.button(button, down)
        }
        fn move_to(&mut self, to: Point, desktop: Rect) -> Result<(), InputError> {
            self.typed.move_to(to, desktop)
        }
        fn move_by(&mut self, dx: i32, dy: i32) -> Result<(), InputError> {
            self.typed.move_by(dx, dy)
        }
        fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), InputError> {
            self.typed.scroll(dx, dy)
        }
        fn type_text(&mut self, text: &str) -> Result<(), InputError> {
            self.typed.type_text(text)
        }
    }

    #[test]
    fn the_keyboard_is_ready_before_the_clipboard_changes() {
        for refuses in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let mut app = Headless::prepare(folder.path()).unwrap();
            let found = Arc::new(Mutex::new(Vec::new()));
            let (typed, clipboard, finds) =
                (app.typed.clone(), app.clipboard.clone(), found.clone());
            let backends = Backends {
                input: Some(Arc::new(move || {
                    let slow = Slow {
                        typed: typed.clone(),
                        clipboard: clipboard.clone(),
                        found: finds.clone(),
                        refuses,
                    };
                    Ok(Box::new(Simulator::new(slow, Duration::ZERO)) as _)
                })),
                ..app.backends()
            };
            app.run(backends).unwrap();
            app.clipboard.copy(Content::text("old"));
            courier(&app).deliver(&Content::text("new"), Delivery::CopyAndPaste);
            assert_eq!(lock(&found)[0], Content::text("old"));
            assert_eq!(app.clipboard.paste(), Content::text("new"));
            assert_eq!(pressed(&app).contains(&Key::V), !refuses);
            assert_eq!(notices(&app), usize::from(refuses));
        }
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
        post.send(parcel("one", None));
        std::thread::sleep(Duration::from_millis(150));
        post.send(parcel("two", None));
        post.send(parcel("three", None));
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
    fn the_layout_is_switched_when_the_text_was_read_and_the_clipboard_is_back() {
        use deck_layout::testing::{ru, us};
        let (_folder, app) = start();
        app.layouts.set_up(vec![us(), ru()]);
        app.clipboard.copy(Content::text("mine"));
        let post = Post::open(courier(&app)).unwrap();
        let (typed, clipboard) = (app.typed.clone(), app.clipboard.clone());
        let layouts = app.layouts.clone();
        let application = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while typed.events().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(100));
            (layouts.switches(), clipboard.paste())
        });
        post.send(parcel("fixed", Some(ru().id)));
        let (switches, pasted) = application.join().unwrap();
        assert_eq!((switches, pasted), (vec![], Content::text("fixed")));
        until(|| app.layouts.switches() == [1]);
        assert_eq!(app.clipboard.paste(), Content::text("mine"));
        assert_eq!(notices(&app), 0);
    }

    #[test]
    fn the_user_is_told_when_only_the_layout_was_not_switched() {
        use deck_layout::testing::{ru, us};
        let (_folder, app) = start();
        app.layouts.set_up(vec![us(), ru()]);
        app.layouts.refuse_switch(true);
        notices(&app);
        courier(&app).switch_to(&ru().id);
        let notice = app.requests.try_iter().find_map(|request| match request {
            crate::services::Request::Notify(notice) => Some(notice),
            _ => None,
        });
        let title = notice.unwrap().title;
        assert!(title.ends_with(&us().name), "{title}");
    }

    fn until(done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    const REOFFER: &str = "application/x-kde-onlyReplaceEmpty";

    #[test]
    fn what_a_clipboard_manager_kept_alive_comes_back_without_its_note() {
        let (_folder, app) = start();
        let old = Content::text("old").with(HTML, *b"<b>old</b>");
        app.clipboard.copy(old.clone().with(REOFFER, *b"1"));
        notices(&app);
        courier(&app).deliver(&Content::text("new"), Delivery::Paste);
        assert_eq!(app.clipboard.paste(), old);
        assert_eq!(notices(&app), 0);
    }

    #[test]
    fn it_is_said_each_time_when_the_old_content_is_not_taken() {
        let (_folder, app) = start();
        let courier = courier(&app);
        notices(&app);
        for _ in 0..2 {
            app.clipboard.refuse(false);
            app.clipboard.copy(Content::text("old"));
            let (typed, clipboard) = (application(&app), app.clipboard.clone());
            let refusal = std::thread::spawn(move || {
                let got = typed.join().unwrap();
                clipboard.refuse(true);
                got
            });
            courier.deliver(&Content::text("new"), Delivery::Paste);
            assert_eq!(refusal.join().unwrap(), Content::text("new"));
            assert_eq!(app.clipboard.paste(), Content::text("new"));
            assert_eq!(notices(&app), 1);
            app.typed.take();
        }
    }

    /// The real case, with KDE's clipboard manager in a session of its own:
    /// `cargo test -p rizzy-deck --lib --no-run`, then
    /// `scripts/clipboard-session.sh <the test binary> --ignored --exact <the name of this test>`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "replaces the clipboard: run it with scripts/clipboard-session.sh"]
    fn what_klipper_offers_again_comes_back_after_a_paste() {
        let is_private = std::env::var_os("RIZZY_DECK_CLIPBOARD_TEST").is_some_and(|on| on == "1");
        assert!(
            is_private,
            "this replaces the clipboard; use scripts/clipboard-session.sh"
        );
        let old =
            |text: &str| Content::text(text).with(HTML, format!("<b>{text}</b>").into_bytes());
        // The other application: this test once more, in a process of its own until it is killed.
        // What the process of the history itself puts there is never recorded.
        const HOLD: &str = "RIZZY_DECK_TEST_HOLD";
        if let Ok(text) = std::env::var(HOLD) {
            let clipboard = deck_clipboard::backend::open().unwrap();
            clipboard.set(&old(&text), false).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let mut klipper = std::process::Command::new("plasmawindowed")
            .arg("org.kde.plasma.clipboard")
            .env("QT_QPA_PLATFORM", "wayland")
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("plasmawindowed, which is part of plasma-workspace");
        let outcome = std::panic::catch_unwind(|| {
            let open = || deck_clipboard::backend::open().unwrap();
            let eventually = |what: &str, is_so: &mut dyn FnMut() -> bool| {
                let until = Instant::now() + Duration::from_secs(15);
                while !is_so() {
                    assert!(Instant::now() < until, "{what}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            };
            let reader = open();
            let now = || reader.current().unwrap().content;
            // An application copies and quits, with `meanwhile` in between.
            let copy_and_quit = |text: &str, meanwhile: &mut dyn FnMut()| {
                let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--ignored", "--exact"])
                    .arg(std::thread::current().name().unwrap())
                    .env(HOLD, text)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                eventually("it is copied", &mut || {
                    now().plain_text().as_deref() == Some(text)
                });
                meanwhile();
                std::thread::sleep(Duration::from_millis(500));
                owner.kill().unwrap();
                owner.wait().unwrap();
                std::thread::sleep(Duration::from_millis(500));
            };
            // Klipper keeps nothing before it has started.
            eventually("Klipper starts", &mut || {
                copy_and_quit("first", &mut || ());
                now().plain_text().is_some()
            });

            let folder = tempfile::tempdir().unwrap();
            let mut app = Headless::prepare(folder.path()).unwrap();
            let backends = Backends {
                clipboard_history: Some(Arc::new(|| {
                    Ok(Arc::from(deck_clipboard::backend::open().unwrap()))
                })),
                ..app.backends()
            };
            app.run(backends).unwrap();
            let engine = app.services.clipboard.engine().unwrap();
            let entries = || engine.snapshot().entries.clone();

            copy_and_quit("old", &mut || {
                eventually("it is recorded", &mut || entries().len() == 1);
            });
            // Nobody else is left to offer it.
            assert_eq!(now().plain_text().as_deref(), Some("old"));
            assert_eq!(entries().len(), 1);
            assert_eq!(entries()[0].copies, 1, "Klipper is not the user");

            let typed = app.typed.clone();
            let application = std::thread::spawn(move || {
                let clipboard = deck_clipboard::backend::open().unwrap();
                let until = Instant::now() + Duration::from_secs(10);
                while typed.events().is_empty() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(1));
                }
                clipboard.current().unwrap().content.plain_text()
            });
            notices(&app);
            courier(&app).deliver(&Content::text("new"), Delivery::Paste);
            assert_eq!(application.join().unwrap().as_deref(), Some("new"));
            // Klipper gets the time to do something about it.
            std::thread::sleep(Duration::from_millis(500));
            let back = now();
            assert_eq!(back.plain_text().as_deref(), Some("old"));
            assert_eq!(back.get(HTML), old("old").get(HTML));
            assert_eq!(notices(&app), 0);
            assert_eq!(entries().len(), 1);
        });
        let _ = klipper.kill();
        let _ = klipper.wait();
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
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
        let of = |app: &str| {
            let window = FocusedWindow {
                app_id: app.into(),
                ..FocusedWindow::default()
            };
            paste_keys(is_terminal(&window))
        };
        let is_linux = Platform::current() == Platform::Linux;
        for terminal in [
            "org.kde.konsole",
            "Alacritty",
            "com.mitchellh.ghostty",
            "com.gexperts.Tilix",
            "org.gnome.Console",
            "org.gnome.Terminal",
            "org.wezfurlong.wezterm",
        ] {
            let keys = of(terminal);
            assert_eq!(
                keys.modifiers.contains(Modifiers::SHIFT),
                is_linux,
                "{terminal}"
            );
        }
        for keys in [of("org.mozilla.firefox"), paste_keys(false)] {
            assert!(!keys.modifiers.contains(Modifiers::SHIFT));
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
            assert_eq!(label, delivery.name());
        }
        assert_eq!(options.len(), stored.len());
    }

    /// The application where only the focused window may use the clipboard, which is that of GPUI for
    /// tests.
    fn with_toolkit_alone(cx: &mut TestAppContext) -> (tempfile::TempDir, Headless) {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let backends = Backends {
            clipboard_history: None,
            ..app.backends()
        };
        app.run(backends).unwrap();
        app.install(cx);
        (folder, app)
    }

    fn clipboard(cx: &mut TestAppContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn was_told(cx: &mut TestAppContext, title: &str) -> bool {
        cx.update(|cx| lock(&cx.global::<Post>().courier.told).contains(title))
    }

    /// Lets time pass for the waits of the delivery.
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
        let (_folder, app) = with_toolkit_alone(cx);
        cx.update(|cx| super::deliver("\u{1f600}", Delivery::Copy, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("\u{1f600}"));
        assert!(app.typed.events().is_empty());

        cx.update(|cx| super::deliver("a", Delivery::CopyAndPaste, cx));
        wait(cx, "pasting", |_| app.typed.events().len() == 4);
        assert_eq!(clipboard(cx).as_deref(), Some("a"));
        app.typed.take();

        cx.update(|cx| super::deliver("b", Delivery::Paste, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("b"));
        wait(cx, "pasting", |_| app.typed.events().len() == 4);
        wait(cx, "restoring", |cx| clipboard(cx).as_deref() == Some("a"));
        assert!(!was_told(cx, LOST));
    }

    #[gpui_kit::test]
    fn what_the_toolkit_cannot_bring_back_is_not_replaced_by_nothing(cx: &mut TestAppContext) {
        let (_folder, app) = with_toolkit_alone(cx);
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
            cx.update(|cx| super::deliver("x", Delivery::Paste, cx));
            wait(cx, "pasting", |_| app.typed.events().len() == 4);
            cx.executor().advance_clock(READ * 2);
            cx.run_until_parked();
            assert_eq!(clipboard(cx).as_deref(), Some("x"), "case {place}");
            assert!(was_told(cx, LOST));
        }
    }

    #[gpui_kit::test]
    fn an_empty_clipboard_is_not_called_brought_back(cx: &mut TestAppContext) {
        let (_folder, app) = with_toolkit_alone(cx);
        cx.update(|cx| super::deliver("x", Delivery::Paste, cx));
        wait(cx, "pasting", |_| app.typed.events().len() == 4);
        assert_eq!(clipboard(cx).as_deref(), Some("x"));
        assert!(was_told(cx, LOST));
        // Copying on purpose needs no words.
        cx.update(|cx| lock(&cx.global::<Post>().courier.told).clear());
        cx.update(|cx| super::deliver("y", Delivery::CopyAndPaste, cx));
        wait(cx, "pasting", |_| app.typed.events().len() == 8);
        assert!(!was_told(cx, LOST));
    }

    #[gpui_kit::test]
    fn the_toolkit_copies_where_no_key_can_be_pressed(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        let refuse = || Err(ServiceError::unavailable(ServiceId::Input, "no permission"));
        let backends = Backends {
            input: Some(Arc::new(refuse)),
            clipboard_history: None,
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
        cx.update(|cx| super::deliver("c", Delivery::Paste, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("c"));
        assert!(was_told(cx, COPIED));
        assert!(app.typed.events().is_empty());
    }

    /// The clipboard of the toolkit is left alone where the application has a way of its own.
    #[gpui_kit::test]
    fn delivers_without_a_window(cx: &mut TestAppContext) {
        let (_folder, app) = start();
        app.install(cx);
        app.clipboard.copy(Content::text("mine"));
        let application = application(&app);
        cx.update(|cx| super::deliver("", Delivery::Copy, cx));
        cx.update(|cx| super::deliver("x", Delivery::Paste, cx));
        assert_eq!(application.join().unwrap(), Content::text("x"));
        settle(cx, "bringing it back", |_| app.clipboard.puts().len() == 2);
        assert_eq!(app.clipboard.paste(), Content::text("mine"));
        assert_eq!(clipboard(cx), None);
    }
}
