//! The keyboard layouts of Linux desktops.
//!
//! | Desktop | Layouts | Active | Changes | Switching | Status |
//! |---|---|---|---|---|---|
//! | KDE | keymap, checked with KWin's list | KWin | signals | KWin | run in a nested Plasma 6 |
//! | Sway | keymap, checked with its IPC | IPC, if all keyboards agree | events | IPC | tested against a fake server |
//! | Hyprland | keymap, checked with its IPC | IPC | events | IPC | not run on Hyprland yet; the parsing and the commands are tested |
//! | X11 | the names of XKB | XKB | events | XKB | run on a separate Xwayland server, not on X.Org yet |
//! | GNOME | gsettings | gsettings | gsettings | none | not run on GNOME yet |
//! | Other Wayland desktops | keymap | only if there is one layout | none | none | |
//!
//! The keymap is what the compositor gives every window, so the tables have the options of the user
//! and layouts that are not among those of the system. Programs that compose text from the keys of a layout
//! are not in it; [`InputMethods`] asks them.

mod gnome;
mod hyprland;
mod input_method;
mod kde;
mod keymap;
mod other;
mod state;
mod sway;
mod x11;

pub use input_method::InputMethods;
pub use state::{KeyState, Press};

use super::LayoutBackend;
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::wayland::keyboard;
use deck_core::keys::Modifiers;
use deck_layout::Layout;
use xkbcommon::xkb;

/// Who has the layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Kde,
    Sway,
    Hyprland,
    X11,
    Gnome,
    OtherWayland,
}

fn choose(session: &Session) -> Result<Choice> {
    if session.is_gnome() && (session.wayland || session.x_display) {
        // Also on X11, where GNOME loads one layout at a time.
        Ok(Choice::Gnome)
    } else if session.is_x11() {
        Ok(Choice::X11)
    } else if !session.wayland {
        Err(InputError::unsupported(
            "Reading the keyboard layouts",
            "it needs Windows, macOS or Linux with a desktop session",
        ))
    } else if session.hyprland.is_some() {
        Ok(Choice::Hyprland)
    } else if session.sway.is_some() {
        Ok(Choice::Sway)
    } else if session.is_kde() {
        Ok(Choice::Kde)
    } else {
        Ok(Choice::OtherWayland)
    }
}

pub(super) fn open() -> Result<Box<dyn LayoutBackend>> {
    let session = Session::from_env();
    Ok(match choose(&session)? {
        Choice::Kde => Box::new(kde::Kde::open()?),
        Choice::Sway => Box::new(sway::Sway::open(&session)?),
        Choice::Hyprland => Box::new(hyprland::Hyprland::open()?),
        Choice::X11 => Box::new(x11::X11::open()?),
        Choice::Gnome => Box::new(gnome::Gnome::open()?),
        Choice::OtherWayland => Box::new(other::OtherWayland::new(session.desktop)),
    })
}

/// One keymap with all layouts, and where it has each of them.
fn keymap_of_session() -> Result<(xkb::Keymap, Vec<Option<u32>>)> {
    match choose(&Session::from_env())? {
        Choice::X11 => all_groups(x11::X11::open()?.keymap()?),
        Choice::Gnome => gnome::Gnome::open()?.keymap(),
        _ => all_groups(keymap::parse(keyboard::keymap()?)?),
    }
}

fn all_groups(keymap: xkb::Keymap) -> Result<(xkb::Keymap, Vec<Option<u32>>)> {
    let groups = (0..keymap.num_layouts()).map(Some).collect();
    Ok((keymap, groups))
}

/// What each key types in the first layout of the compositor's keymap, by evdev code, as a keysym.
pub fn keysyms() -> Result<Vec<(u16, u32)>> {
    Ok(keymap::keysyms(&keymap::parse(keyboard::keymap()?)?))
}

/// The layouts of the compositor's keymap.
fn wayland_layouts() -> Result<Vec<Layout>> {
    let layouts = keymap::layouts(&keymap::parse(keyboard::keymap()?)?);
    Ok(with_locales(layouts))
}

fn with_locales(mut layouts: Vec<Layout>) -> Vec<Layout> {
    deck_layout::add_locales(&mut layouts, &super::locales::locales());
    layouts
}

/// The modifiers that are held, and whether Caps Lock is on. `None` if the desktop does not tell.
fn modifiers() -> Result<Option<(Modifiers, bool)>> {
    let session = Session::from_env();
    if session.is_x11() {
        x11::modifiers().map(Some)
    } else if session.wayland && session.is_kde() {
        keyboard::kwin_modifiers()
    } else {
        Ok(None)
    }
}

pub(super) fn held_modifiers() -> Result<Option<Modifiers>> {
    Ok(modifiers()?.map(|(held, _)| held))
}

/// Whether Caps Lock is on. `None` if the desktop does not tell, which only KDE and X11 sessions do. The
/// light of the keyboard tells it as well.
pub fn caps_lock() -> Result<Option<bool>> {
    Ok(modifiers()?.map(|(_, caps_lock)| caps_lock))
}

/// The desktop's list and the keymap were read one after the other and are not about the same layouts.
fn mismatch(service: &'static str, listed: usize, found: usize) -> InputError {
    let message = format!("it lists {listed} keyboard layouts, but the keymap has {found}");
    InputError::service(service, message)
}

fn not_switched(service: &'static str) -> InputError {
    InputError::service(service, "it did not switch the keyboard layout")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::session;

    #[test]
    fn sessions_get_their_backend() {
        let wayland = ("WAYLAND_DISPLAY", "wayland-0");
        let x11 = ("DISPLAY", ":0");
        let desktop = |name| ("XDG_CURRENT_DESKTOP", name);
        let choice = |variables: &[(&str, &str)]| choose(&session(variables)).unwrap();
        assert_eq!(choice(&[wayland, x11, desktop("KDE")]), Choice::Kde);
        assert_eq!(choice(&[x11, desktop("KDE")]), Choice::X11);
        assert_eq!(choice(&[x11, desktop("ubuntu:GNOME")]), Choice::Gnome);
        assert_eq!(choice(&[wayland, desktop("GNOME")]), Choice::Gnome);
        assert_eq!(choice(&[wayland, ("SWAYSOCK", "/run/s")]), Choice::Sway);
        let hyprland = ("HYPRLAND_INSTANCE_SIGNATURE", "abc");
        assert_eq!(choice(&[wayland, x11, hyprland]), Choice::Hyprland);
        assert_eq!(choice(&[wayland, desktop("COSMIC")]), Choice::OtherWayland);
        let error = choose(&session(&[])).unwrap_err();
        assert!(matches!(error, InputError::Unsupported(_)));
    }
}
