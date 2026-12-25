//! The tray icon and its menu.
//!
//! - **Linux**: a StatusNotifierItem over D-Bus (`ksni`), which KDE, most panels and GNOME with the
//!   AppIndicator extension show. No GTK. When no tray is running yet, the item waits for one.
//! - **Windows and macOS**: the notification area and the menu bar (`tray-icon`). Not run on these
//!   systems yet.
//!
//! The menu acts through [`Request`]s, so the tray knows nothing about windows.

use super::icon::IconImage;
use crate::services::Request;
use deck_core::flume::Sender;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(not(target_os = "linux"))]
#[path = "native.rs"]
mod platform;

pub use platform::Tray;

/// Why there is no tray icon.
#[derive(Debug, thiserror::Error)]
#[error("the tray icon is not available: {0}")]
pub struct TrayError(pub String);

/// Whether the user can see the icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    /// Not known yet.
    #[default]
    Starting,
    /// It is there.
    Shown,
    /// The desktop has no tray, or none right now.
    Missing,
}

/// The entries of the menu, in order; `None` is a separator.
const MENU: [Option<Item>; 4] = [
    Some(Item::Palette),
    Some(Item::Window),
    None,
    Some(Item::Quit),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Palette,
    Window,
    Quit,
}

impl Item {
    const fn label(self) -> &'static str {
        match self {
            Self::Palette => "Show Palette",
            Self::Window => "Open Rizzy Deck",
            Self::Quit => "Quit",
        }
    }

    fn send(self, requests: &Sender<Request>) {
        let request = match self {
            Self::Palette => Request::ShowPalette,
            Self::Window => Request::ShowWindow,
            Self::Quit => Request::Quit,
        };
        if requests.send(request).is_err() {
            log::warn!("the tray was used after the application had quit");
        }
    }
}

/// The sizes the icon is drawn in; the desktop picks one.
fn images(color: deck_core::color::Rgb) -> Vec<IconImage> {
    [16, 22, 32, 48, 64]
        .into_iter()
        .map(|size| super::icon::draw(size, color))
        .collect()
}
