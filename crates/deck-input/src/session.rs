//! What the environment says about the desktop session.

use std::path::PathBuf;

/// The session variables that pick a backend.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Session {
    /// `XDG_CURRENT_DESKTOP`, lowercase.
    pub desktop: String,
    pub wayland: bool,
    pub x_display: bool,
    pub runtime_dir: Option<PathBuf>,
    pub hyprland: Option<String>,
    pub sway: Option<PathBuf>,
    pub i3: Option<PathBuf>,
}

impl Session {
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| get(name).filter(|value| !value.is_empty());
        Self {
            desktop: get("XDG_CURRENT_DESKTOP")
                .or_else(|| get("XDG_SESSION_DESKTOP"))
                .unwrap_or_default()
                .to_lowercase(),
            // Some shells export WAYLAND_DISPLAY late, so the session type counts as well.
            wayland: get("WAYLAND_DISPLAY").is_some()
                || get("XDG_SESSION_TYPE").as_deref() == Some("wayland"),
            x_display: get("DISPLAY").is_some(),
            runtime_dir: get("XDG_RUNTIME_DIR").map(PathBuf::from),
            hyprland: get("HYPRLAND_INSTANCE_SIGNATURE"),
            sway: get("SWAYSOCK").map(PathBuf::from),
            i3: get("I3SOCK").map(PathBuf::from),
        }
    }

    /// A real X11 session, not Xwayland.
    pub fn is_x11(&self) -> bool {
        self.x_display && !self.wayland
    }

    pub fn is_kde(&self) -> bool {
        self.desktop
            .split(':')
            .any(|name| matches!(name, "kde" | "plasma"))
    }

    pub fn is_gnome(&self) -> bool {
        self.desktop.split(':').any(|name| name == "gnome")
    }
}

#[cfg(test)]
pub(crate) fn session(variables: &[(&str, &str)]) -> Session {
    Session::from_lookup(|name| {
        variables
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xwayland_is_not_an_x11_session() {
        assert!(session(&[("DISPLAY", ":0")]).is_x11());
        assert!(!session(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")]).is_x11());
        assert!(!session(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "wayland")]).is_x11());
        assert!(!session(&[("DISPLAY", "")]).is_x11());
    }

    #[test]
    fn desktops_can_be_a_list() {
        assert!(session(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]).is_gnome());
        assert!(session(&[("XDG_CURRENT_DESKTOP", "KDE")]).is_kde());
        assert!(!session(&[("XDG_CURRENT_DESKTOP", "sway")]).is_kde());
    }
}
