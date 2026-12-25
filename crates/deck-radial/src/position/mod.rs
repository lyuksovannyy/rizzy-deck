//! Where the pointer is when a menu opens, where the system says so.
//!
//! | System | Source |
//! |---|---|
//! | KDE Plasma | a small script in KWin, which knows `workspace.cursorPos` |
//! | Hyprland | `cursorpos` on its socket |
//! | X11 | `QueryPointer` |
//! | Other Wayland desktops (GNOME, Sway, ...) | nothing |
//! | Windows | `GetCursorPos` |
//! | macOS | `CGEventGetLocation` |
//!
//! Wayland has no way for a program to ask for the pointer: it only hears about it over its own
//! windows. Where nothing is known, [`OpenAt::resolve`](crate::OpenAt::resolve) falls back to the
//! middle of the screen. An overlay that covers the screen could also learn the position when the
//! pointer enters it: leave out the origin of [`SessionEvent::Opened`](crate::SessionEvent) and
//! draw the ring around the first position. But the display server only says so after the next
//! frame or the next motion, and with a grabbed mouse there is no motion, so a ring that waits for
//! it would open late or not at all.
//!
//! The coordinates are those of the whole desktop: logical pixels on Wayland and macOS, physical
//! ones on X11 and on Windows for a process that is aware of the DPI, as this app is.
//!
//! KDE Plasma and Hyprland also say which screen that is. A Wayland program only knows its screens
//! by name for sure: it is told their sizes in more than one unit and does not have to add up.

use crate::geometry::{Point, Rect};

#[cfg(target_os = "linux")]
mod kwin;
#[cfg(target_os = "linux")]
mod linux;

/// A display, as the desktop describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    /// The name of the output, such as "DP-1".
    pub name: String,
    /// What it shows of the desktop, in the coordinates of [`Located::pointer`].
    pub bounds: Rect,
}

/// An answer of the [`PointerLocator`].
#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    /// Where the pointer is on the desktop.
    pub pointer: Point,
    /// The display it is on, if the system said so as well.
    pub screen: Option<Screen>,
}

impl Located {
    /// A position without a screen.
    pub const fn new(pointer: Point) -> Self {
        Self {
            pointer,
            screen: None,
        }
    }
}

/// Asks the system for the pointer. Keep one: some systems need a connection.
pub struct PointerLocator {
    #[cfg(target_os = "linux")]
    source: linux::Source,
}

impl PointerLocator {
    /// Finds out what to ask. Returns at once.
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            source: linux::Source::new(),
        }
    }

    /// Whether this system can say where the pointer is at all.
    pub fn is_supported(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.source.is_supported();
        #[cfg(not(target_os = "linux"))]
        cfg!(any(windows, target_os = "macos"))
    }

    /// Where the pointer is, or `None` if that cannot be known. Takes some milliseconds on Linux,
    /// and never longer than a quarter of a second or so.
    pub fn locate(&mut self) -> Option<Located> {
        #[cfg(target_os = "linux")]
        return self.source.locate();
        #[cfg(windows)]
        return crate::capture::windows::cursor().map(Located::new);
        #[cfg(target_os = "macos")]
        return crate::capture::macos::cursor().map(Located::new);
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        None
    }
}

impl Default for PointerLocator {
    fn default() -> Self {
        Self::new()
    }
}
