//! What goes into and comes out of the manager.

use crate::HotkeyError;
use deck_core::injected::{KeyEffect, OwnInput};
use deck_core::keys::Modifiers;
use deck_core::paths::Paths;
use deck_core::shortcut::{Shortcut, Trigger};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// One of the ways to get a system-wide shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// Linux: the desktop itself, through the XDG GlobalShortcuts portal. Keys only.
    Portal,
    /// Linux: an X11 server. Grabs keys and watches mouse buttons.
    X11,
    /// Windows: `RegisterHotKey`. Keys only. A shortcut with the main Enter also takes the one on
    /// the numpad.
    WindowsHotkey,
    /// Windows: low-level keyboard and mouse hooks.
    WindowsHook,
    /// macOS: `RegisterEventHotKey`. Keys only, needs no permission.
    MacHotkey,
    /// macOS: a `CGEventTap`. Keys and mouse buttons, needs a permission.
    MacEventTap,
}

impl BackendKind {
    /// A name for people.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Portal => "Desktop shortcuts (XDG portal)",
            Self::X11 => "X11",
            Self::WindowsHotkey => "Windows hotkey",
            Self::WindowsHook => "Windows input hook",
            Self::MacHotkey => "macOS hotkey",
            Self::MacEventTap => "macOS event tap",
        }
    }

    /// Whether a shortcut served this way is kept from the focused program. Otherwise that
    /// program sees the key or click too. `pass_through` is [`HotkeySpec::pass_through`], which
    /// only X11 can follow: the other backends either always take the keys or never do.
    pub fn consumes(self, shortcut: Shortcut, pass_through: bool) -> bool {
        match self {
            Self::Portal | Self::WindowsHotkey | Self::MacHotkey => true,
            Self::X11 => !pass_through && !is_observed_only(shortcut),
            Self::WindowsHook | Self::MacEventTap => false,
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.title())
    }
}

/// Mouse buttons, and modifier keys on their own (push-to-talk on the right Ctrl). No system can
/// claim these for one program, only watch them.
pub(crate) fn is_observed_only(shortcut: Shortcut) -> bool {
    match shortcut.trigger {
        Trigger::Mouse(_) => true,
        Trigger::Key(key) => key.as_modifier().is_some(),
    }
}

/// Down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyState {
    /// The key or button went down.
    Pressed,
    /// It came up again.
    Released,
}

impl HotkeyState {
    pub(crate) const fn from_down(down: bool) -> Self {
        if down { Self::Pressed } else { Self::Released }
    }
}

/// A registered shortcut was pressed or released.
///
/// The two always alternate for one id, starting with [`HotkeyState::Pressed`]. A key that
/// repeats while held does not press again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyEvent {
    /// The id given to [`register`](crate::HotkeyManager::register).
    pub id: String,
    /// What happened.
    pub state: HotkeyState,
    /// When. [`MediaClock::at`](deck_core::media::MediaClock::at) converts it to a media time.
    pub at: Instant,
}

/// A binding that belongs to keys which the deck is to press. See
/// [`uses_of`](crate::HotkeyManager::uses_of).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyUse {
    /// The binding.
    pub id: String,
    /// What becomes of the keys.
    pub effect: KeyEffect,
    /// Whether they are all of its keys. Otherwise it has other modifiers.
    pub is_exact: bool,
}

/// Any key or mouse button, for a macro recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawEvent {
    /// The key or button.
    pub input: Trigger,
    /// What happened. Repeats of a held key are left out.
    pub state: HotkeyState,
    /// When.
    pub at: Instant,
}

/// A shortcut to register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    /// Names the binding in events. The desktop remembers the user's changes under it, so keep it
    /// the same between runs.
    pub id: String,
    /// The keys.
    pub shortcut: Shortcut,
    /// Further keys that do the same: those with [more
    /// modifiers](deck_core::shortcut::Shortcut::with_more_modifiers), as
    /// [`share_out`](deck_core::shortcut::share_out) gave them out. One that cannot be had is
    /// [missing](BindingStatus::missing), and the rest works all the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Shortcut>,
    /// What it does, for the desktop's own shortcut settings.
    pub description: String,
    /// Whether the focused program should get the keys, too. It prefers the backends that then
    /// only watch ([`BackendKind::consumes`]); where there is none, the keys are taken all the
    /// same.
    #[serde(default)]
    pub pass_through: bool,
}

impl HotkeySpec {
    /// A shortcut from its parts.
    pub fn new(id: impl Into<String>, shortcut: Shortcut, description: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            shortcut,
            also: Vec::new(),
            description: description.into(),
            pass_through: false,
        }
    }

    /// Sets [`Self::also`].
    #[must_use]
    pub fn with_also(mut self, also: Vec<Shortcut>) -> Self {
        self.also = also;
        self
    }

    /// Sets [`Self::pass_through`].
    #[must_use]
    pub fn with_pass_through(mut self, pass_through: bool) -> Self {
        self.pass_through = pass_through;
        self
    }
}

/// How far a binding has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingState {
    /// Being set up; wait a moment.
    Starting,
    /// The desktop is asking the user, and nothing else can serve it meanwhile.
    WaitingForUser,
    /// It works.
    Active,
    /// The user took its keys away in the desktop's settings.
    Disabled,
    /// It does not work; [`BindingStatus::reason`] says why.
    Failed,
}

/// What one backend made of a binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackendAttempt {
    /// The backend.
    pub backend: BackendKind,
    /// How far it has come.
    pub state: BindingState,
    /// The reason, and what to do about it. Empty while starting and when there is nothing to say.
    pub message: String,
}

/// The state of one binding, for the user interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BindingStatus {
    /// The id it was registered with.
    pub id: String,
    /// What it does.
    pub description: String,
    /// The shortcut that was asked for.
    pub shortcut: Shortcut,
    /// The further keys that were asked for ([`HotkeySpec::also`]).
    pub also: Vec<Shortcut>,
    /// The keys that really trigger it, as the desktop words them, if the desktop has a say.
    pub effective_text: Option<String>,
    /// All keys that really trigger it. Empty while it does not work, or if the desktop's wording
    /// cannot be understood. [`Self::shortcut`] is not among them after the user chose others in the
    /// desktop's settings.
    pub keys: Vec<Shortcut>,
    /// The keys of [`Self::also`] that do not work, with the reason as the end of a sentence:
    /// "another program has it".
    pub missing: Vec<(Shortcut, String)>,
    /// How far it has come.
    pub state: BindingState,
    /// The backend that serves it. Only with [`BindingState::Active`].
    pub backend: Option<BackendKind>,
    /// Whether the focused program is kept from seeing the shortcut.
    pub consumed: bool,
    /// Why it is served the way it is, or not at all, in words for the user.
    pub reason: String,
    /// Every backend that was tried, best first.
    pub attempts: Vec<BackendAttempt>,
}

/// How a shortcut gets [further keys](HotkeySpec::also) on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoreModifiers {
    /// Without any effort of the user.
    Quiet,
    /// The desktop asks about each of them and lists it on its own: GNOME.
    Listed,
    /// Only in the configuration of the desktop: Hyprland. [`HotkeySpec::also`] is ignored.
    ByHand,
    /// Not at all, or nobody knows. [`HotkeySpec::also`] is ignored.
    No,
}

/// Whether a backend can be used on this system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackendStatus {
    /// The backend.
    pub backend: BackendKind,
    /// Whether it can work.
    pub available: bool,
    /// What it is good for, or what is missing and how to get it.
    pub message: String,
}

/// A snapshot from [`status`](crate::HotkeyManager::status).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HotkeyStatus {
    /// Every binding, by id.
    pub bindings: Vec<BindingStatus>,
    /// Every backend of this system, best first.
    pub backends: Vec<BackendStatus>,
    /// Why shortcuts cannot be recorded here, if so.
    pub capture_problem: Option<String>,
}

impl HotkeyStatus {
    /// The binding with this id.
    pub fn binding(&self, id: &str) -> Option<&BindingStatus> {
        self.bindings.iter().find(|binding| binding.id == id)
    }
}

/// Writes the desktop entry that Linux desktops need to know the app by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The program that `Exec` names. The desktop rejects an entry whose program is missing.
    pub program: PathBuf,
    /// The icon's name or path.
    pub icon: String,
    /// Keeps it out of the application menus.
    pub hidden: bool,
}

/// How a [`HotkeyManager`](crate::HotkeyManager) works.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HotkeyConfig {
    /// The app's reverse-domain id, `io.github.someone.App`.
    ///
    /// On Linux the portal files the shortcuts under it and only accepts it if
    /// `<app_id>.desktop` is installed. Use the app's own: KDE keeps one list per id, and programs
    /// that share an id delete each other's shortcuts.
    pub app_id: String,
    /// The app's name, for messages and a generated desktop entry.
    pub app_name: String,
    /// Creates `<app_id>.desktop` in the user's applications directory when no such entry is
    /// installed, and brings one up to date that was created this way: the program may have moved.
    /// Any other entry is never changed.
    pub desktop_entry: Option<DesktopEntry>,
    /// Where to remember what was registered with the desktop. `None` remembers nothing, and the
    /// desktop then may ask the user again after a restart if they changed the keys there.
    pub state_dir: Option<PathBuf>,
    /// The backends to try, best first. Empty picks them for the system.
    pub backends: Vec<BackendKind>,
    /// Accepts shortcuts that [`Shortcut::is_valid_global`] warns about, such as a plain letter.
    pub allow_any_shortcut: bool,
    /// Lets macOS show its permission prompt when a shortcut needs one.
    pub ask_for_permission: bool,
    /// Knows the keys that the program itself presses, so that they run no shortcut. Share it with
    /// whatever presses them.
    pub own_input: OwnInput,
    /// Reads what the keys type in the first layout of a Wayland session, as evdev codes and keysyms.
    /// Used on Linux where no X server tells it. `None`, or nothing found, takes the usual key map.
    pub key_map: Option<KeyMapReader>,
}

/// See [`HotkeyConfig::key_map`]. It may block for a moment.
pub type KeyMapReader = fn() -> Option<Vec<(u16, u32)>>;

impl HotkeyConfig {
    /// The defaults, remembering the desktop's shortcuts in deck-core's state directory.
    pub fn new(app_id: impl Into<String>, app_name: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            app_name: app_name.into(),
            desktop_entry: None,
            state_dir: Paths::resolve().ok().map(|paths| paths.state_dir),
            backends: Vec::new(),
            allow_any_shortcut: false,
            ask_for_permission: true,
            own_input: OwnInput::default(),
            key_map: None,
        }
    }

    /// Sets [`Self::desktop_entry`].
    pub fn with_desktop_entry(mut self, entry: DesktopEntry) -> Self {
        self.desktop_entry = Some(entry);
        self
    }

    /// Sets [`Self::state_dir`].
    pub fn with_state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.state_dir = Some(dir.into());
        self
    }

    /// Sets [`Self::own_input`].
    pub fn with_own_input(mut self, own: OwnInput) -> Self {
        self.own_input = own;
        self
    }

    /// Sets [`Self::key_map`].
    pub fn with_key_map(mut self, read: KeyMapReader) -> Self {
        self.key_map = Some(read);
        self
    }

    /// Sets [`Self::backends`].
    pub fn with_backends(mut self, backends: impl IntoIterator<Item = BackendKind>) -> Self {
        self.backends = backends.into_iter().collect();
        self
    }
}

/// How to record a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    /// How long to wait. [`Duration::MAX`] waits until something is pressed.
    pub timeout: Duration,
    /// Keeps the keys from every other program meanwhile, so that recording Super+Space does not
    /// open the launcher that has it now. Mice are not affected. On macOS this needs the
    /// Accessibility permission and is skipped without it.
    ///
    /// The recording returns at the press; other programs get the keyboard back when the recorded
    /// keys are up again.
    pub exclusive: bool,
    /// Accepts a modifier tapped on its own, such as the right Ctrl for push-to-talk.
    pub modifier_keys: bool,
}

impl CaptureOptions {
    /// Watches only, for this long.
    pub const fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            exclusive: false,
            modifier_keys: false,
        }
    }
}

/// What a recording has seen so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CaptureProgress {
    Held(Modifiers),
    Done(Result<Shortcut, HotkeyError>),
}
