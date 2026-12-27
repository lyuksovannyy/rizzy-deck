//! The operating system, and the error for things it does not provide.

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fmt;

/// The environment variable that keeps the app away from input devices. With any value but an empty
/// one or `0`, no virtual keyboard or mouse is created, nothing is simulated, no mouse is grabbed,
/// no hook that swallows input is installed, and no key is read. For running the app next to somebody's work.
pub const NO_INPUT_DEVICES_ENV: &str = "RIZZY_DECK_NO_INPUT_DEVICES";

/// Whether this process may create, grab and simulate input devices; see [`NO_INPUT_DEVICES_ENV`].
pub fn input_devices_allowed() -> bool {
    allows(std::env::var_os(NO_INPUT_DEVICES_ENV).as_deref())
}

fn allows(no_input_devices: Option<&OsStr>) -> bool {
    no_input_devices.is_none_or(|value| value.is_empty() || value == "0")
}

/// An operating system rizzy-deck supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// Linux, and any other Unix that is not macOS.
    Linux,
    /// Windows.
    Windows,
    /// macOS.
    MacOs,
}

impl Platform {
    /// The platform this binary was built for.
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    /// The name shown to people: "Linux", "Windows" or "macOS".
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Something the operating system or this machine cannot do.
///
/// Feature crates wrap it with `#[error(transparent)] Platform(#[from] PlatformError)`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    /// The feature needs something that is missing here.
    #[error("{feature} is not available on this {os} system: {hint}")]
    Unsupported {
        /// What was asked for, starting a sentence, such as "Virtual camera".
        feature: String,
        /// The OS it was asked of.
        os: Platform,
        /// What is missing and how to get it, such as "load the v4l2loopback kernel module".
        hint: String,
    },
}

impl PlatformError {
    /// An [`Unsupported`](Self::Unsupported) error for the current platform.
    pub fn unsupported(feature: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::Unsupported {
            feature: feature.into(),
            os: Platform::current(),
            hint: hint.into(),
        }
    }
}

/// What to call a display on Windows: its model, and its number, which tells two of the same model
/// apart. `device` is the name that GDI has for it, `\\.\DISPLAY1`.
pub fn windows_display_name(device: &str, model: Option<&str>) -> String {
    let short = device.trim_start_matches(r"\\.\");
    let number = short
        .get(..7)
        .filter(|start| start.eq_ignore_ascii_case("DISPLAY"))
        .map(|_| &short[7..])
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    let display = match number {
        Some(number) => format!("Display {number}"),
        None => short.to_owned(),
    };
    match model.map(str::trim).filter(|model| !model.is_empty()) {
        Some(model) => format!("{model} ({display})"),
        None => display,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_of_one_model_have_different_names() {
        let name = windows_display_name;
        assert_eq!(
            name(r"\\.\DISPLAY2", Some("DELL U2720Q")),
            "DELL U2720Q (Display 2)"
        );
        assert_eq!(name(r"\\.\DISPLAY1", None), "Display 1");
        assert_eq!(name(r"\\.\DISPLAY10", Some(" ")), "Display 10");
        assert_eq!(name("WinDisc", None), "WinDisc");
    }

    #[test]
    fn current_matches_the_build_target() {
        let expected = match std::env::consts::OS {
            "windows" => Platform::Windows,
            "macos" => Platform::MacOs,
            _ => Platform::Linux,
        };
        assert_eq!(Platform::current(), expected);
    }

    #[test]
    fn input_devices_can_be_forbidden() {
        for (value, allowed) in [
            (None, true),
            (Some(""), true),
            (Some("0"), true),
            (Some("1"), false),
            (Some("yes"), false),
        ] {
            assert_eq!(allows(value.map(OsStr::new)), allowed, "{value:?}");
        }
    }

    #[test]
    fn unsupported_names_the_feature_the_os_and_the_fix() {
        let error = PlatformError::Unsupported {
            feature: "Virtual camera".into(),
            os: Platform::MacOs,
            hint: "install the camera extension".into(),
        };
        assert_eq!(
            error.to_string(),
            "Virtual camera is not available on this macOS system: install the camera extension"
        );
        let PlatformError::Unsupported { os, .. } = PlatformError::unsupported("x", "y");
        assert_eq!(os, Platform::current());
    }
}
