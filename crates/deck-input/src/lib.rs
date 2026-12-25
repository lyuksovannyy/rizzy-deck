//! Input for rizzy-deck: it presses keys and moves the pointer, knows the focused window, and lists
//! the displays. It has no UI and no async runtime; what waits, waits in its own thread.
//!
//! # Simulating input
//!
//! [`open_simulator`] returns an [`InputSimulator`]. Keys are the physical positions of
//! [`deck_core::keys::Key`]; [`type_text`](InputSimulator::type_text) types characters, whatever
//! the layout is. The simulator remembers what it holds and lets go when it is dropped, so a macro
//! that fails half way leaves no key stuck.
//!
//! ```no_run
//! use deck_core::keys::MouseButton;
//! use deck_input::{DisplaySelector, Position, SimulatorOptions, open_simulator};
//!
//! let mut input = open_simulator(SimulatorOptions::default())?;
//! input.shortcut("Ctrl+L".parse().unwrap())?;
//! input.type_text("Привет, 世界\n")?;
//! let middle = Position::Fraction { x: 0.5, y: 0.5 };
//! input.move_abs(&DisplaySelector::Primary, middle)?;
//! input.button_click(MouseButton::Left)?;
//! # Ok::<(), deck_input::InputError>(())
//! ```
//!
//! # Watching the focused window
//!
//! [`open_watcher`] returns a [`WindowWatcher`], which has the current [`FocusedWindow`] and a
//! stream of changes.
//!
//! ```no_run
//! let watcher = deck_input::open_watcher()?;
//! let events = watcher.watch()?;
//! while let Ok(window) = events.recv() {
//!     println!("{:?}", window.map(|w| w.title));
//! }
//! # Ok::<(), deck_input::InputError>(())
//! ```
//!
//! # Platforms
//!
//! | | Input | Text | Focused window | Displays |
//! |---|---|---|---|---|
//! | Linux, Wayland | uinput | depends on the desktop, see [`simulate::linux::text`] | KDE, Hyprland, Sway; GNOME with an extension | yes |
//! | Linux, X11 | uinput, or XTEST | XTEST | yes | yes |
//! | Windows | `SendInput` | Unicode events | yes | yes |
//! | macOS | `CGEventPost` | Unicode events | yes | yes |
//!
//! The Linux code was run on KDE Plasma 6 and Hyprland (Wayland) and against an X server without a
//! desktop; Sway, i3 and GNOME were not available. The Windows and macOS code compiles for those
//! systems but was not run on them yet. The modules [`simulate`], [`window`] and [`display`] say it
//! in detail.
//!
//! # Permissions
//!
//! - Linux: write access to `/dev/uinput`. The error has the udev rule and the commands that grant
//!   it; [`simulate::linux::uinput::check_access`] tests it.
//! - Windows: none, but windows of programs that run as administrator ignore the input unless this
//!   app runs as administrator too.
//! - macOS: Accessibility, both to send input and to read window titles.
//!
//! With the environment variable `RIZZY_DECK_NO_INPUT_DEVICES=1`, [`open_simulator`] refuses and
//! creates no device. Use it to run the app next to somebody's work.

pub mod display;
mod error;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod session;
pub mod simulate;
#[cfg(target_os = "linux")]
mod wayland;
pub mod window;
#[cfg(target_os = "linux")]
mod x11;

pub use display::{Display, DisplaySelector, Point, Position, Rect, displays, pointer_position};
pub use error::{InputError, Result};
pub use simulate::{
    Backend, BackendChoice, InputSimulator, Recorder, SimulatedEvent, Simulator, SimulatorOptions,
    TextMethod, TextOptions, open as open_simulator,
};
pub use window::{FocusedWindow, WindowEvents, WindowWatcher, open as open_watcher};

/// Copies text from a process that has no focused window, which Wayland refuses to an ordinary
/// client. Uses the data control protocol; the text stays until something else is copied or this
/// process ends. Blocks for a moment.
///
/// # Errors
///
/// [`InputError::Unsupported`] outside of a Wayland session, where every process may use the
/// clipboard in the usual way of the GUI toolkit, and on compositors without data control (GNOME).
pub fn copy_without_focus(text: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    if session::Session::from_env().wayland {
        return wayland::clipboard::copy(text);
    }
    let _ = text;
    Err(no_data_control())
}

/// Whether [`copy_without_focus`] and [`paste_without_focus`] work here. Looks at the clipboard's
/// types but not at its content. Blocks for a moment.
///
/// # Errors
///
/// As for [`copy_without_focus`].
pub fn check_clipboard_without_focus() -> Result<()> {
    #[cfg(target_os = "linux")]
    if session::Session::from_env().wayland {
        return wayland::clipboard::check();
    }
    Err(no_data_control())
}

/// Puts text on the clipboard, lets `press` press the paste shortcut, and puts the old content back
/// once the focused application has taken the text. Clipboard managers that know the mark of a
/// password do not keep the text. Blocks until then.
///
/// # Errors
///
/// As for [`copy_without_focus`], and when no application takes the text within `timeout`; the old
/// content is back then, too.
pub fn paste_without_focus(
    text: &str,
    timeout: std::time::Duration,
    press: impl FnOnce() -> Result<()>,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    if session::Session::from_env().wayland {
        return wayland::clipboard::paste(text, timeout, press);
    }
    let _ = (text, timeout, press);
    Err(no_data_control())
}

fn no_data_control() -> InputError {
    deck_core::platform::PlatformError::unsupported(
        "Data control",
        "it belongs to Wayland; use the clipboard of the GUI toolkit",
    )
    .into()
}
