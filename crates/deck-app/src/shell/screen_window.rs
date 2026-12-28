//! Which of GPUI's displays a window belongs on.

use gpui_kit::{App, Bounds, Pixels, PlatformDisplay};
use std::rc::Rc;

/// The Wayland display with this name, such as "DP-1".
///
/// What GPUI says about the place and the size of a Wayland display is wrong as soon as one is scaled
/// (gpui-fast-linux 0.1.24). The names are how it makes the ids.
#[cfg(target_os = "linux")]
pub(crate) fn wayland_display(name: &str, cx: &App) -> Option<gpui_kit::DisplayId> {
    let wanted = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_DNS, name.as_bytes());
    let displays = cx.displays();
    let display = (displays.iter()).find(|display| display.uuid().ok() == Some(wanted))?;
    Some(display.id())
}

/// The display with the number that Core Graphics has for it, or else the primary one. Where it is does not
/// tell: GPUI says of every display that it begins at 0, 0 (gpui-fast-macos 0.1.24).
#[cfg(target_os = "macos")]
pub(crate) fn mac_display(number: &str, cx: &App) -> Option<Rc<dyn PlatformDisplay>> {
    let number: Option<u64> = number.parse().ok();
    let displays = cx.displays().into_iter();
    let mut there = displays.filter(|display| Some(u64::from(display.id())) == number);
    there.next().or_else(|| cx.primary_display())
}

/// The display with this point of the desktop, in GPUI's pixels, or else the primary one. Not for Wayland.
pub(crate) fn display_at(at: Option<(f64, f64)>, cx: &App) -> Option<Rc<dyn PlatformDisplay>> {
    let displays = cx.displays();
    let there = at.and_then(|at| {
        let is_there = |display: &&Rc<dyn PlatformDisplay>| contains(display.bounds(), at);
        displays.iter().find(is_there).cloned()
    });
    there
        .or_else(|| cx.primary_display())
        .or_else(|| displays.first().cloned())
}

fn contains(bounds: Bounds<Pixels>, (x, y): (f64, f64)) -> bool {
    let inside = |at: f64, start: Pixels, length: Pixels| {
        at >= f64::from(start) && at < f64::from(start + length)
    };
    inside(x, bounds.origin.x, bounds.size.width) && inside(y, bounds.origin.y, bounds.size.height)
}

#[cfg(test)]
mod tests {
    use super::contains;
    use gpui_kit::{Bounds, point, px, size};

    #[test]
    fn a_point_is_on_one_of_two_displays() {
        let left = Bounds::new(point(px(-1920.0), px(0.0)), size(px(1920.0), px(1080.0)));
        let right = Bounds::new(point(px(0.0), px(0.0)), size(px(2560.0), px(1440.0)));
        for (at, is_left) in [
            ((-0.5, 3.0), true),
            ((0.0, 3.0), false),
            ((-1920.0, 0.0), true),
        ] {
            assert_eq!(
                (contains(left, at), contains(right, at)),
                (is_left, !is_left)
            );
        }
        assert!(!contains(left, (-5.0, 1200.0)) && !contains(right, (-5.0, 1200.0)));
    }
}
