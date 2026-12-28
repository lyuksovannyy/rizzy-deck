//! Which program opens pictures, videos and sounds when somebody double-clicks one.
//!
//! Installing Rizzy Deck only lists it under "Open with", which is done by what is in `packaging`. It becomes the
//! default for something only if the user presses the button of the setting [`SETTING`], or chooses it in the
//! system.
//!
//! - **Linux**: `xdg-mime` writes the choice into the `mimeapps.list` of the user, and it is read from there.
//! - **Windows**: only the user can choose, on a page of the system's settings, which the button opens. Not run on
//!   this OS yet.
//! - **macOS**: only explained. Not run on this OS yet.

use deck_core::paths::HOME_ENV;
use deck_core::settings::{Section as _, SettingDescriptor, SettingKind};
use deck_media::kind::{Kind, TYPES};
use std::io;

#[cfg(test)]
mod packaging;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// The id of [`setting`].
pub(crate) const SETTING: &str = "viewer.default_app";

/// The setting with the button. It has no value in the store, as the system keeps the choice, so the settings page
/// and the palette add it.
pub(crate) fn setting() -> SettingDescriptor {
    let section = crate::services::ViewerSettings::NAME;
    let title = "Default for pictures, videos and sounds";
    SettingDescriptor::new(section, "default_app", title, SettingKind::Entries)
        .with_description("Which program opens a file when you double-click it.")
        .with_keywords([
            "open with",
            "file associations",
            "file types",
            "double-click",
            "media",
        ])
}

/// Files that are chosen a program for together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// With animations.
    Pictures,
    /// Films.
    Videos,
    /// Music and other sounds.
    Sounds,
}

impl Group {
    /// All of them.
    pub const ALL: [Self; 3] = [Self::Pictures, Self::Videos, Self::Sounds];

    /// What its files are called, in small letters.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Pictures => "pictures",
            Self::Videos => "videos",
            Self::Sounds => "sounds",
        }
    }

    const fn of(kind: Kind) -> Self {
        match kind {
            Kind::Picture | Kind::Animation => Self::Pictures,
            Kind::Video => Self::Videos,
            Kind::Sound => Self::Sounds,
        }
    }

    /// The MIME types of each type of its files.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn mimes(self) -> impl Iterator<Item = &'static [&'static str]> {
        let of_it = TYPES.iter().filter(move |it| Self::of(it.kind) == self);
        of_it.map(|it| it.mimes)
    }
}

/// How many of the files of a [`Group`] open in Rizzy Deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    /// Every type of them.
    All,
    /// Some types.
    Some,
    /// None that anybody has chosen it for.
    None,
}

/// What the system says, and what can be done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// [`Associations::make_default`] works. The shares of [`Group::ALL`].
    Here([Share; 3]),
    /// Only the user can choose, at this address in the system's settings.
    InSettings(String),
    /// Nothing can be done from here, and this says how the user does it.
    ByHand(String),
}

/// Why Rizzy Deck did not become the default.
#[derive(Debug, thiserror::Error)]
pub enum AssociationError {
    /// This system wants the user to do it.
    #[error("only you can choose the default, in the settings of the system")]
    Unsupported,
    /// The program that writes the choice is not installed.
    #[error("the program xdg-mime is missing. Install the package xdg-utils and try again")]
    NoTool,
    /// It could not be started.
    #[error("xdg-mime did not start: {0}")]
    Start(#[from] io::Error),
    /// It ended with an error.
    #[error("xdg-mime failed: {0}")]
    Failed(String),
    /// It is written, but something more important says otherwise.
    #[error(
        "another program is still the default for some of them. Choose Rizzy Deck in the settings of your desktop"
    )]
    Kept,
}

/// The choice of the system. Every call may take a moment.
pub trait Associations: Send + Sync {
    /// Finds out how it is now.
    fn look(&self) -> Standing;
    /// Makes Rizzy Deck the default for these files, after the user has asked for it.
    fn make_default(&self, groups: &[Group]) -> Result<(), AssociationError>;
}

/// The choice of this system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemAssociations;

impl Associations for SystemAssociations {
    fn look(&self) -> Standing {
        if std::env::var_os(HOME_ENV).is_some() {
            return Standing::ByHand(format!(
                "This Rizzy Deck runs from a folder of its own ({HOME_ENV}), so it leaves the default programs of \
                 the system alone."
            ));
        }
        platform::look()
    }

    fn make_default(&self, groups: &[Group]) -> Result<(), AssociationError> {
        // As the button is not there then.
        if std::env::var_os(HOME_ENV).is_some() {
            return Err(AssociationError::Unsupported);
        }
        platform::make_default(groups)
    }
}

/// For an application without a system, as in tests.
pub(crate) struct NoAssociations;

impl Associations for NoAssociations {
    fn look(&self) -> Standing {
        Standing::ByHand("There is no system to ask.".into())
    }

    fn make_default(&self, _: &[Group]) -> Result<(), AssociationError> {
        Err(AssociationError::Unsupported)
    }
}
