//! What the settings and Diagnostics show.

#![expect(
    clippy::disallowed_macros,
    reason = "makes the texts for the screen, and knows no key"
)]

use deck_macos::Permission;
use std::fmt;

/// Whether the reader reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// The option is off: no thread, no open device.
    Off,
    /// It reads what is typed.
    Reading,
    /// It is set up, and reads nothing at the moment.
    Paused(Pause),
    /// It cannot read before the user has done something. Never empty.
    NeedsSetup(Vec<Setup>),
}

/// The name of an app for the settings. `Debug` hides it, so that no log becomes a diary of the apps
/// that somebody uses.
#[derive(Clone, PartialEq, Eq)]
pub struct AppName(String);

impl AppName {
    /// The name, for the screen only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<T: Into<String>> From<T> for AppName {
    fn from(name: T) -> Self {
        Self(name.into())
    }
}

impl fmt::Debug for AppName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppName")
    }
}

/// Why nothing is read at the moment. `Debug` is for the log and does not name the app;
/// [`text`](Self::text) is for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pause {
    /// It was switched on a moment ago and has not looked at the system yet.
    Starting,
    /// A window of the deck has the keyboard.
    OwnWindow,
    /// The app is on a list of apps to leave alone.
    Listed(AppName),
    /// The app is full screen.
    Fullscreen(AppName),
    /// Nobody knows which app has the keyboard.
    UnknownApp,
    /// The screen is locked, the computer sleeps, or another user's session is in front. Or this is
    /// not known.
    Locked,
    /// A password field, or secure input on macOS. Or this was not checked yet.
    Protected,
    /// A shortcut or a macro is being recorded.
    Recording,
    /// Text is composed by an input method, not by a plain layout. Or one runs and does not say.
    InputMethod,
    /// Nobody knows which layout is active in this window.
    LayoutUnknown,
    /// Only one layout is set up, so there is nothing to fix.
    OneLayout,
    /// macOS has stopped the reader several times. [`check_again`](crate::Typing::check_again)
    /// starts it.
    Stopped,
}

impl Pause {
    /// The text for the screen. Never log it: it can have the name of an app.
    pub fn text(&self) -> String {
        let reason = match self {
            Self::Starting => "starting".into(),
            Self::OwnWindow => format!("{} is in front", deck_core::APP_NAME),
            Self::Listed(app) => format!("{} is on the list", app.as_str()),
            Self::Fullscreen(app) => format!("{} is full screen", app.as_str()),
            Self::UnknownApp => "it is not known which app has the keyboard".into(),
            Self::Locked => "the screen is locked".into(),
            Self::Protected => "a password field, or an app that protects the keyboard".into(),
            Self::Recording => "recording".into(),
            Self::InputMethod => "an input method is active".into(),
            Self::LayoutUnknown => "it is not known which keyboard layout is active".into(),
            Self::OneLayout => "only one keyboard layout is set up".into(),
            Self::Stopped => "macOS keeps stopping it".into(),
        };
        format!("Paused: {reason}")
    }
}

/// Something that is missing before anything can be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// Linux: the user is not in the group that may read the keyboard.
    NotInGroup {
        /// The group that the devices belong to.
        group: String,
    },
    /// Linux: the user is in the group since this session was started.
    OldSession {
        /// The group that the devices belong to.
        group: String,
    },
    /// Linux: this session is in the group, and the devices refuse all the same.
    Refused {
        /// The group that the devices belong to.
        group: String,
    },
    /// Keys cannot be pressed, so nothing could be fixed. What is missing for it.
    CannotPress(String),
    /// Linux: the desktop does not tell which window is focused.
    AppUnknown,
    /// Linux: the desktop does not tell when the screen is locked.
    LockUnknown,
    /// The desktop does not tell which layout is active.
    LayoutUnknown,
    /// macOS: the permission "Accessibility".
    Accessibility,
    /// macOS: the permission "Input Monitoring".
    InputMonitoring,
    /// The system gave no memory that stays out of swap and crash reports.
    NoProtectedMemory,
    /// [`NO_INPUT_DEVICES_ENV`](deck_core::platform::NO_INPUT_DEVICES_ENV) is set.
    Forbidden,
    /// There is no reader for this system.
    Unsupported,
    /// The system refused for another reason, which is this.
    System(String),
}

impl Setup {
    /// What the system says.
    pub(crate) fn from_error(error: &std::io::Error) -> Self {
        Self::System(format!("The system refused: {error}."))
    }

    /// Why keys cannot be pressed.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn cannot_press(error: &deck_input::InputError) -> Self {
        Self::CannotPress(format!("{error}."))
    }

    /// The problem, as a sentence.
    pub fn heading(&self) -> &'static str {
        match self {
            Self::NotInGroup { .. } => "The keyboard cannot be read yet.",
            Self::OldSession { .. } => "One step is left.",
            Self::Refused { .. } | Self::System(_) => "The keyboard cannot be read.",
            Self::CannotPress(_) => "Keys cannot be pressed yet, so nothing is read.",
            Self::AppUnknown => "This desktop does not tell which app has the keyboard.",
            Self::LockUnknown => "This desktop does not tell when the screen is locked.",
            Self::LayoutUnknown => "This desktop does not tell which keyboard layout is active.",
            Self::Accessibility => "Rizzy Deck may not read and press keys yet.",
            Self::InputMonitoring => "Rizzy Deck may not read keys yet.",
            Self::NoProtectedMemory | Self::Forbidden | Self::Unsupported => "Nothing is read.",
        }
    }

    /// What it means and what to do.
    pub fn text(&self) -> String {
        match self {
            Self::NotInGroup { group } => format!(
                "This needs the \"{group}\" group. Run the command, then log out and in again. \
                 Every program you run can then read your keyboard."
            ),
            Self::OldSession { group } => format!(
                "You are in the \"{group}\" group, but not yet in this session. Log out and in \
                 again."
            ),
            Self::Refused { group } => format!(
                "You are in the \"{group}\" group, but the devices still refuse. Check the \
                 permissions of /dev/input/event*, or whether the app is sandboxed."
            ),
            Self::CannotPress(reason) | Self::System(reason) => reason.clone(),
            Self::AppUnknown => "So what you type is not read.".into(),
            Self::LockUnknown => {
                "Nothing is read, because your password would be read, too. Selected text can still be \
                 fixed where the desktop lets apps read it. Otherwise use \u{201c}Fix Keyboard Layout \
                 of a Text\u{2026}\u{201d} in the palette."
                    .into()
            }
            Self::LayoutUnknown => "Without it, what you typed cannot be typed again.".into(),
            Self::Accessibility => "Allow it under Accessibility.".into(),
            Self::InputMonitoring => "Allow it under Input Monitoring, then start it again. If it \
                                      is not in the list, add it with \"+\"."
                .into(),
            Self::NoProtectedMemory => {
                "The system gave no memory that stays out of swap and crash reports.".into()
            }
            Self::Forbidden => format!(
                "{} is set. Start the app without it.",
                deck_core::platform::NO_INPUT_DEVICES_ENV
            ),
            Self::Unsupported => "This version cannot read the keyboard on this system.".into(),
        }
    }

    /// The command for the user to copy. The app never runs it.
    pub fn command(&self) -> Option<String> {
        match self {
            Self::NotInGroup { group } => Some(format!("sudo usermod -aG {group} $USER")),
            _ => None,
        }
    }

    /// The command that takes back [`Self::command`].
    pub fn undo_command(&self) -> Option<String> {
        match self {
            Self::NotInGroup { group } => Some(leave_command(group)),
            _ => None,
        }
    }

    /// The permission to open in System Settings.
    pub fn permission(&self) -> Option<Permission> {
        match self {
            Self::Accessibility => Some(Permission::Accessibility),
            Self::InputMonitoring => Some(Permission::InputMonitoring),
            _ => None,
        }
    }
}

/// The command with which the user leaves a group.
pub fn leave_command(group: &str) -> String {
    format!("sudo gpasswd -d $USER {group}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_is_on_the_screen_and_not_in_the_log() {
        let status = Status::Paused(Pause::Listed("KeePassXC".into()));
        assert_eq!(format!("{status:?}"), "Paused(Listed(AppName))");
        let Status::Paused(pause) = status else {
            unreachable!()
        };
        assert_eq!(pause.text(), "Paused: KeePassXC is on the list");
    }

    #[test]
    fn the_group_is_the_one_of_the_device() {
        let group = "plugdev".to_owned();
        let setup = Setup::NotInGroup { group };
        assert!(setup.text().contains("\"plugdev\""));
        let command = setup.command();
        assert_eq!(command.unwrap(), "sudo usermod -aG plugdev $USER");
        let undo = setup.undo_command();
        assert_eq!(undo.unwrap(), "sudo gpasswd -d $USER plugdev");
    }
}
