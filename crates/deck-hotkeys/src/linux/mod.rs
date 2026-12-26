//! Linux: the desktop portal and X11.
//!
//! Run for real on KDE Plasma 6 (Wayland); see the crate documentation for what exactly.

mod hyprland;
mod kde;
mod layout;
mod portal;
mod sys;
mod worker;
mod x11;

use crate::hub::{Backend, Hub};
use crate::{BackendKind, HotkeyConfig, MoreModifiers};
use std::sync::Arc;

pub(crate) fn backends(hub: &Arc<Hub>, config: &HotkeyConfig) -> Vec<Box<dyn Backend>> {
    let kinds = match config.backends.as_slice() {
        [] => &[default_backend()],
        chosen => chosen,
    };
    kinds
        .iter()
        .filter_map(|kind| -> Option<Box<dyn Backend>> {
            Some(match kind {
                BackendKind::Portal => Box::new(portal::Portal::new(hub, config)),
                BackendKind::X11 => Box::new(x11::X11::new(hub)),
                _ => return None,
            })
        })
        .collect()
}

/// The backend of this session. No other one fills in for it: under Wayland the X11 server only
/// hears of keys while one of its own windows has the focus, and on X11 the portal has nothing that
/// the server lacks, but asks the user.
fn default_backend() -> BackendKind {
    backend_for(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

fn backend_for(get: impl Fn(&str) -> Option<String>) -> BackendKind {
    // Some shells export WAYLAND_DISPLAY late, so the session type counts as well.
    let is_wayland =
        get("WAYLAND_DISPLAY").is_some() || get("XDG_SESSION_TYPE").as_deref() == Some("wayland");
    if !is_wayland && get("DISPLAY").is_some() {
        BackendKind::X11
    } else {
        BackendKind::Portal
    }
}

pub(crate) fn only_the_desktop() -> bool {
    default_backend() == BackendKind::Portal
}

pub(crate) fn more_modifiers() -> MoreModifiers {
    more_modifiers_for(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

fn more_modifiers_for(get: impl Fn(&str) -> Option<String>) -> MoreModifiers {
    if backend_for(&get) == BackendKind::X11 {
        return MoreModifiers::Quiet;
    }
    let desktops = get("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let is = |name: &str| desktops.split(':').any(|it| it.eq_ignore_ascii_case(name));
    if is("KDE") {
        MoreModifiers::Quiet
    } else if is("GNOME") {
        MoreModifiers::Listed
    } else if is("Hyprland") || get("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        MoreModifiers::ByHand
    } else {
        MoreModifiers::No
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_is_only_used_without_wayland() {
        use BackendKind::{Portal, X11};
        let (wayland, x11) = (("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0"));
        let session = ("XDG_SESSION_TYPE", "wayland");
        for (variables, expected) in [
            (&[wayland, x11][..], Portal),
            (&[wayland], Portal),
            (&[session, x11], Portal),
            (&[("XDG_SESSION_TYPE", "x11"), x11], X11),
            (&[x11], X11),
            (&[], Portal),
        ] {
            let get = |name: &str| {
                let found = variables.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| (*value).to_owned())
            };
            assert_eq!(backend_for(get), expected, "{variables:?}");
        }
    }

    #[test]
    fn the_desktop_decides_how_more_modifiers_work() {
        use MoreModifiers::{ByHand, Listed, No, Quiet};
        let wayland = ("WAYLAND_DISPLAY", "wayland-0");
        let desktop = |name| ("XDG_CURRENT_DESKTOP", name);
        for (variables, expected) in [
            (&[wayland, desktop("KDE")][..], Quiet),
            (&[wayland, desktop("ubuntu:GNOME")], Listed),
            (&[wayland, desktop("Hyprland")], ByHand),
            (&[wayland, ("HYPRLAND_INSTANCE_SIGNATURE", "a")], ByHand),
            (&[wayland, desktop("sway")], No),
            (&[("DISPLAY", ":0"), desktop("GNOME")], Quiet),
        ] {
            let get = |name: &str| {
                let found = variables.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| (*value).to_owned())
            };
            assert_eq!(more_modifiers_for(get), expected, "{variables:?}");
        }
    }
}
