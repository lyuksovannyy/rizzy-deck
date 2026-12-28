//! System-wide shortcuts for Linux (Wayland and X11), Windows and macOS.
//!
//! ```no_run
//! use deck_hotkeys::{HotkeyConfig, HotkeyManager, HotkeyState};
//!
//! let manager = HotkeyManager::new(HotkeyConfig::new("io.github.someone.App", "App"));
//! let events = manager.events();
//! manager.register("talk", "Ctrl+F9".parse()?, "Push to talk")?;
//! for event in events {
//!     match event.state {
//!         HotkeyState::Pressed => println!("{} is down", event.id),
//!         HotkeyState::Released => println!("{} is up", event.id),
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Guarantees
//!
//! - [`HotkeyState::Pressed`] and [`HotkeyState::Released`] alternate for every binding, starting
//!   with a press. Key repeat, a second device that reports the same key, and two backends that
//!   see the same press are filtered out.
//! - What is held is released when its binding is removed or changed, when its device or backend
//!   goes away, when a recording starts, and when the manager is dropped.
//! - Keys need exactly the modifiers of the shortcut, or those of one of the further combinations that
//!   a binding can have ([`HotkeySpec::also`]). All of them are one binding: the first press of any
//!   counts, and it is held until the key goes up, whatever happens to the modifiers.
//! - Mouse buttons and lone modifiers also work with more held, so that Mouse4 still works while Shift
//!   is held to run in a game, unless another binding fits better.
//!
//! # Design
//!
//! Each way to get shortcuts is a backend on a thread of its own, behind one trait. A binding is
//! offered to the best backend that can express it, and to the next one if that fails. While a
//! desktop still waits for the user's answer, the next backend serves the binding in the meantime.
//! If the user took the keys away in the desktop's settings, no other backend brings them back.
//! [`HotkeyManager::status`] has the outcome of every attempt in words for the user.
//!
//! | System | Keys | Mouse buttons, lone modifiers | Recording, raw events |
//! |---|---|---|---|
//! | Wayland | [`Portal`] | not available | not available |
//! | X11 | [`X11`] | [`X11`] | [`X11`] |
//! | Windows | [`WindowsHotkey`], then [`WindowsHook`] | [`WindowsHook`] | [`WindowsHook`] |
//! | macOS | [`MacHotkey`], then [`MacEventTap`] | [`MacEventTap`] | [`MacEventTap`] |
//!
//! The first backend for keys keeps them from the focused program. Everything else is only watched,
//! so that program gets the key or click too ([`BindingStatus::consumed`]). On X11, Windows and
//! macOS, keys with [`HotkeySpec::pass_through`] are only watched as well.
//!
//! On Wayland only the desktop sees the keyboard and mouse. Through its portal it reports the presses
//! and releases of registered keys, and nothing else: a mouse button or a lone modifier is refused
//! with [`HotkeyError::KeysOnly`], every key is taken from the focused program also with
//! [`HotkeySpec::pass_through`], and [`HotkeyManager::capture_next`] and
//! [`HotkeyManager::raw_events`] return an error. A Linux session without a display server that is
//! known counts as Wayland.
//!
//! [`Portal`]: BackendKind::Portal
//! [`X11`]: BackendKind::X11
//! [`WindowsHotkey`]: BackendKind::WindowsHotkey
//! [`WindowsHook`]: BackendKind::WindowsHook
//! [`MacHotkey`]: BackendKind::MacHotkey
//! [`MacEventTap`]: BackendKind::MacEventTap
//!
//! # Keys that the deck presses itself
//!
//! Give the [`OwnInput`](deck_core::injected::OwnInput) that the simulator uses to
//! [`HotkeyConfig::with_own_input`]: then those keys run no shortcut, and where the system allows it, the
//! focused program gets them although they belong to a shortcut.
//!
//! | System | What happens to the shortcut | The focused program gets the key |
//! |---|---|---|
//! | KDE | off for the moment of the press | yes |
//! | GNOME | the activation is dropped by its time | no |
//! | Hyprland | the activation is dropped by counting | no |
//! | X11 | not grabbed while the deck holds the key | yes |
//! | Windows | not registered for the moment of the press | yes |
//! | macOS | moves to [`MacEventTap`] with the first press | yes, with Accessibility |
//!
//! # The same shortcut with more modifiers
//!
//! A game holds Ctrl, and F13 should work all the same. No system but Hyprland has a shortcut that ignores
//! modifiers, so each combination is registered. The focused program goes on to get the modifiers.
//! [`more_modifiers`] says how it is here.
//!
//! | System | How | What the user sees |
//! |---|---|---|
//! | KDE | several keys on the one entry, through KDE's shortcut service | a list of keys in KDE's settings, no question |
//! | GNOME | one portal shortcut for each | a question about each, and an entry for each: 16 for F13 |
//! | Hyprland | `ignore_mods` in the user's configuration | nothing here |
//! | X11 | one grab for each | nothing |
//! | Windows | one `RegisterHotKey` for each | nothing |
//! | macOS | one `RegisterEventHotKey` for each | nothing |
//!
//! One that another program has is left out and named in [`BindingStatus::missing`]. GNOME may not
//! report the release of a key if a modifier was pressed or let go of while it was held. The next press
//! ends the hold then.
//!
//! # What the systems need
//!
//! - **Linux, portal**: an installed desktop entry `<app_id>.desktop`
//!   ([`HotkeyConfig::desktop_entry`] can create it), and the user's yes in a dialog of the
//!   desktop, once per shortcut. The desktop then lists the shortcuts in its settings, and keys
//!   changed there are taken over ([`BindingStatus::keys`]).
//! - **Linux, X11**: nothing.
//! - **Windows**: nothing.
//! - **macOS**: nothing for keys, as long as the app runs an event loop on its main thread. The
//!   rest needs the Input Monitoring permission; an exclusive recording needs Accessibility.
//!
//! With the environment variable `RIZZY_DECK_NO_INPUT_DEVICES=1`, only the portal is used: no key
//! is taken from another program, no input is watched and no hook is installed. The
//! status of the other backends says so. Use it to run the app next to somebody's work.
//!
//! # Status
//!
//! - Linux ran on KDE Plasma 6.8: the portal with KDE's own services in a virtual Wayland session
//!   (asking, refusing, changing and removing keys), and X11 on Xwayland. Not run on GNOME, Hyprland or an X11 session.
//! - Windows and macOS are complete, but were only compiled. They have not run yet.
//!
//! # Privacy
//!
//! No backend listens to more than it needs. The portal only ever tells of registered shortcuts. The
//! raw events of X11 and the hook and tap of Windows and macOS exist only while a binding, a
//! recording or a receiver of [`HotkeyManager::raw_events`] needs them.

#![warn(missing_docs)]

mod blocked;
mod error;
#[cfg(any(test, windows))]
mod held;
mod hub;
mod manager;
mod matcher;
mod router;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod types;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "unsupported.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod platform;

pub use error::HotkeyError;
pub use manager::HotkeyManager;
pub use types::{
    BackendAttempt, BackendKind, BackendStatus, BindingState, BindingStatus, CaptureOptions,
    DesktopEntry, HotkeyConfig, HotkeyEvent, HotkeySpec, HotkeyState, HotkeyStatus, KeyMapReader,
    KeyUse, MoreModifiers, RawEvent,
};

/// Marks simulated input that must not trigger shortcuts, or macros could trigger each other.
///
/// `deck-input` sets it as `dwExtraInfo` with `SendInput` on Windows, and as the event's
/// `kCGEventSourceUserData` on macOS. The hook and the event tap then skip it. Nothing else knows such
/// marks: `RegisterHotKey`, `RegisterEventHotKey` and the desktops of Linux go by what
/// [`deck_core::injected`] says, and watched keys on X11 by the device they are from.
pub const INJECTED_MARKER: usize = deck_core::injected::MARKER;

/// Whether shortcuts can only come from the desktop's portal here: on Linux, everywhere but in an X11
/// session. An app that must stay out of the desktop's list has none then.
pub fn only_the_desktop() -> bool {
    #[cfg(target_os = "linux")]
    return platform::only_the_desktop();
    #[cfg(not(target_os = "linux"))]
    false
}

/// How shortcuts get [further keys](HotkeySpec::also) in this session.
pub fn more_modifiers() -> MoreModifiers {
    #[cfg(target_os = "linux")]
    return platform::more_modifiers();
    #[cfg(not(target_os = "linux"))]
    if cfg!(any(windows, target_os = "macos")) {
        MoreModifiers::Quiet
    } else {
        MoreModifiers::No
    }
}
