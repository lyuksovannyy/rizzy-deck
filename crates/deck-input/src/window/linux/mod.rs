//! The watchers for Linux desktops. [`open`] picks one; the types are public to choose by hand.

mod gnome;
mod hyprland;
pub(crate) mod i3;
mod kde;

pub(crate) use hyprland::pointer as hyprland_pointer;
pub(crate) use kde::pointer as kde_pointer;

mod x11;

pub use gnome::GnomeWatcher;
pub use hyprland::HyprlandWatcher;
pub use i3::I3Watcher;
pub use kde::KdeWatcher;
pub use x11::X11Watcher;

use super::{FocusedWindow, WindowWatcher};
use crate::error::{InputError, Result};
use crate::session::Session;
use std::path::PathBuf;

/// Opens the watcher for the desktop of this session.
pub fn open() -> Result<Box<dyn WindowWatcher>> {
    let session = Session::from_env();
    Ok(match choose(&session)? {
        Choice::Hyprland => Box::new(HyprlandWatcher::open()?),
        Choice::I3 => Box::new(I3Watcher::open()?),
        Choice::Kde => Box::new(KdeWatcher::open()?),
        Choice::Gnome => Box::new(GnomeWatcher::open()?),
        Choice::X11 => Box::new(X11Watcher::open()?),
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Hyprland,
    I3,
    Kde,
    Gnome,
    X11,
}

fn choose(session: &Session) -> Result<Choice> {
    if session.hyprland.is_some() && session.wayland {
        Ok(Choice::Hyprland)
    } else if session.sway.is_some() && session.wayland {
        Ok(Choice::I3)
    } else if session.is_x11() {
        // Every window manager for X11 has the property, i3, KWin and Mutter too.
        Ok(Choice::X11)
    } else if session.wayland && session.is_kde() {
        Ok(Choice::Kde)
    } else if session.wayland && session.is_gnome() {
        Ok(Choice::Gnome)
    } else if session.wayland {
        Err(InputError::unsupported(
            format!("finding the focused window on \"{}\"", session.desktop),
            "it works on KDE Plasma, GNOME with an extension, Hyprland, Sway and X11 sessions",
        ))
    } else {
        Err(InputError::unsupported(
            "finding the focused window",
            "neither WAYLAND_DISPLAY nor DISPLAY is set, so there is no graphical session",
        ))
    }
}

/// Fills in what `/proc` knows about the process.
fn with_process(app_id: String, title: String, pid: Option<u32>) -> FocusedWindow {
    let pid = pid.filter(|pid| *pid != 0);
    let executable = pid
        .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).ok())
        .map(|path| {
            // The kernel adds this after an update replaced the file.
            match path.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
                Some(path) => PathBuf::from(path),
                None => path,
            }
        });
    let process = pid
        .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .map(|name| name.trim_end().to_owned())
        .filter(|name| !name.is_empty());
    FocusedWindow {
        app_id,
        title,
        pid,
        process,
        executable,
        ..FocusedWindow::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::session;

    #[test]
    fn sessions_get_their_watcher() {
        let wayland = ("WAYLAND_DISPLAY", "wayland-0");
        let x11 = ("DISPLAY", ":0");
        let desktop = |name| ("XDG_CURRENT_DESKTOP", name);
        let choice = |variables: &[(&str, &str)]| choose(&session(variables)).unwrap();
        assert_eq!(choice(&[wayland, x11, desktop("KDE")]), Choice::Kde);
        assert_eq!(choice(&[x11, desktop("KDE")]), Choice::X11);
        assert_eq!(choice(&[wayland, desktop("ubuntu:GNOME")]), Choice::Gnome);
        assert_eq!(choice(&[wayland, ("SWAYSOCK", "/run/s")]), Choice::I3);
        assert_eq!(
            choice(&[wayland, x11, ("HYPRLAND_INSTANCE_SIGNATURE", "abc")]),
            Choice::Hyprland
        );
        let error = choose(&session(&[wayland, desktop("COSMIC")])).unwrap_err();
        assert!(matches!(error, InputError::Unsupported(_)));
        assert!(choose(&session(&[])).is_err());
    }

    #[test]
    fn own_process_is_found() {
        let window = with_process("app".into(), "title".into(), Some(std::process::id()));
        assert_eq!(window.executable, std::env::current_exe().ok());
        assert!(window.process.is_some());
        let nobody = with_process(String::new(), String::new(), Some(0));
        assert_eq!(nobody, FocusedWindow::default());
    }
}
