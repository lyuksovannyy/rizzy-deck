//! A single picture of the screen.

use crate::source::Size;
use deck_core::media::VideoFrame;
use std::path::PathBuf;
use std::time::Duration;

/// How long a window that was closed may still be on the screen, as the desktop fades it out.
pub const FADED: Duration = Duration::from_millis(250);

/// What a still picture is wanted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StillRequest {
    /// Leaves the windows of this process out, where the desktop can (KWin). Say so only when none of
    /// them is open for the user: one that is would be missing in the picture. Where KWin refuses, the
    /// picture is taken only once those that were closed right before are gone, see [`FADED`].
    pub hide_own_windows: bool,
    /// Lets the desktop's own tool select an area where it has one. [`Still::is_area`] then says whether
    /// it did.
    pub can_pick_area: bool,
}

/// A picture of the screen, or of an area that the user has selected with the tool of the desktop.
///
/// It is private: do not write it to a disk or a log. `Debug` shows only its size.
#[derive(Debug, Clone, PartialEq)]
pub struct Still {
    /// The picture, always as packed BGRA.
    pub frame: VideoFrame,
    /// Whether the user has selected it already, so that nobody has to ask again.
    pub is_area: bool,
    /// The screen that it shows, if that is known and it shows just one.
    pub screen: Option<ScreenPlace>,
    /// The file that the desktop has made of the picture, if it could not be deleted. Tell the user.
    pub left_behind: Option<PathBuf>,
}

impl Still {
    /// A picture of a whole screen, or of all of them if `screen` is not known.
    pub fn of_screen(frame: VideoFrame, screen: Option<ScreenPlace>) -> Self {
        Self {
            frame,
            is_area: false,
            screen,
            left_behind: None,
        }
    }
}

/// Which screen a picture is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenPlace {
    /// What the system calls it, such as "DP-1".
    pub name: String,
    /// Where its upper left corner is on the desktop, in pixels. `None` on Wayland, where a window is put
    /// on a screen by the name.
    pub corner: Option<(i32, i32)>,
    /// How large the desktop with all its screens is, in the same pixels, where [`Self::corner`] is known.
    /// A toolkit that counts in others tells their size by it.
    pub desktop: Option<Size>,
}

impl ScreenPlace {
    /// A screen of which only the name is known.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            corner: None,
            desktop: None,
        }
    }
}
