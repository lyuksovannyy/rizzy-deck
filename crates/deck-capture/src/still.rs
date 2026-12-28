//! A single picture of the screen.

use crate::error::CaptureError;
use crate::ffmpeg::Area;
use crate::source::{CaptureOptions, Size};
use crate::stream::CaptureStream;
use deck_core::media::VideoFrame;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a window that was closed may still be on the screen, as the desktop fades it out.
pub const FADED: Duration = Duration::from_millis(250);

/// How long a system that asks nobody may take for a picture.
const PATIENCE: Duration = Duration::from_secs(10);

/// What a still picture is wanted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StillRequest {
    /// Leaves the windows of this process out, where the desktop can (KWin, macOS). Say so only when none
    /// of them is open for the user: one that is would be missing in the picture. Where KWin refuses, the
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
    /// What the system calls it: "DP-1", `\\.\DISPLAY1` on Windows, and on macOS the number that Core
    /// Graphics has for it.
    pub name: String,
    /// Where its upper left corner is on the desktop, in pixels, on macOS in points. `None` on Wayland,
    /// where a window is put on a screen by the name.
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

/// Which of the screens is at this point of the desktop, or else the primary one, which has `true`.
pub(crate) fn screen_at(screens: &[(Area, bool)], (x, y): (i32, i32)) -> Option<usize> {
    let is_there = |(area, _): &(Area, bool)| {
        let inside = |at: i32, start: i32, len: u32| {
            at >= start && i64::from(at) < i64::from(start) + i64::from(len)
        };
        inside(x, area.x, area.size.width) && inside(y, area.y, area.size.height)
    };
    (screens.iter().position(is_there))
        .or_else(|| screens.iter().position(|(_, is_primary)| *is_primary))
        .or_else(|| (!screens.is_empty()).then_some(0))
}

/// The first picture of a screen that can simply be opened, without the pointer. The stream ends with it.
pub(crate) fn first_frame(
    timeout: Duration,
    open: impl FnOnce(&CaptureOptions) -> Result<CaptureStream, CaptureError>,
) -> Result<VideoFrame, CaptureError> {
    let timeout = timeout.min(PATIENCE);
    let end = Instant::now() + timeout;
    let options = CaptureOptions {
        cursor: false,
        timeout,
        ..CaptureOptions::default()
    };
    let stream = open(&options)?;
    stream.next_frame(end.saturating_duration_since(Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators;
    use deck_core::color::Rgb;

    #[test]
    fn a_picture_is_of_the_screen_with_the_pointer() {
        let screen = |x, width, is_primary| {
            let size = Size::new(width, 1080);
            (Area { x, y: 0, size }, is_primary)
        };
        let (left, right) = (0, 1);
        let screens = [screen(-1920, 1920, false), screen(0, 2560, true)];
        for (at, expected) in [
            ((-1, 5), left),
            ((-1920, 1079), left),
            ((0, 0), right),
            // Where no screen is, as one is not as high as the other.
            ((-5, 1200), right),
        ] {
            assert_eq!(screen_at(&screens, at), Some(expected), "{at:?}");
        }
        assert_eq!(screen_at(&screens[..1], (5, 5)), Some(0), "none is primary");
        assert_eq!(screen_at(&[], (0, 0)), None);
    }

    #[test]
    fn one_picture_is_taken_without_the_pointer() {
        let size = Size::new(4, 2);
        let frame = first_frame(Duration::from_secs(120), |options| {
            assert!(!options.cursor && options.timeout <= PATIENCE);
            generators::open_color(Rgb::new(1, 2, 3), 255, size, options)
        });
        assert_eq!(frame.unwrap().width(), 4);
        let error = first_frame(PATIENCE, |_| Err(CaptureError::Cancelled)).unwrap_err();
        assert!(matches!(error, CaptureError::Cancelled));
    }
}
