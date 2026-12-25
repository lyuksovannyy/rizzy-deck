//! Linux: the desktop portal, `/dev/input` and X11.
//!
//! Run for real on KDE Plasma 6 (Wayland); see the crate documentation for what exactly.

mod evdev;
mod layout;
mod portal;
mod sys;
mod worker;
mod x11;

use crate::hub::{Backend, Hub};
use crate::{BackendKind, HotkeyConfig};
use std::sync::Arc;

pub(crate) fn backends(hub: &Arc<Hub>, config: &HotkeyConfig) -> Vec<Box<dyn Backend>> {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let kinds = match config.backends.as_slice() {
        [] => default_order(set("WAYLAND_DISPLAY"), set("DISPLAY")),
        chosen => chosen,
    };
    kinds
        .iter()
        .filter_map(|kind| -> Option<Box<dyn Backend>> {
            Some(match kind {
                BackendKind::Portal => Box::new(portal::Portal::new(hub, config)),
                BackendKind::Evdev => Box::new(evdev::Evdev::new(hub, config)),
                BackendKind::X11 => Box::new(x11::X11::new(hub)),
                _ => return None,
            })
        })
        .collect()
}

/// Under Wayland the X11 server only hears of keys while one of its own windows has the focus, so
/// it is of no use there. On X11 it needs neither a permission nor a question to the user.
fn default_order(wayland: bool, x11: bool) -> &'static [BackendKind] {
    use BackendKind::{Evdev, Portal, X11};
    match (wayland, x11) {
        (false, true) => &[X11, Evdev],
        _ => &[Portal, Evdev],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_is_only_used_without_wayland() {
        use BackendKind::{Evdev, Portal, X11};
        assert_eq!(default_order(true, true), [Portal, Evdev]);
        assert_eq!(default_order(false, true), [X11, Evdev]);
        assert_eq!(default_order(false, false), [Portal, Evdev]);
    }
}
