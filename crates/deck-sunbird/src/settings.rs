//! The settings section of this crate.

use std::path::PathBuf;

use deck_core::settings::{Section, SettingDescriptor, SettingKind};
use serde::{Deserialize, Serialize};

use crate::recordings::Library;

/// Settings of the Discord integration, section `sunbird`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SunbirdSettings {
    /// Look for the plugin.
    pub enabled: bool,
    /// The call recorder's folder; empty to use the one the recorder is set to.
    pub recordings: String,
}

impl Default for SunbirdSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            recordings: String::new(),
        }
    }
}

impl SunbirdSettings {
    /// The library of recordings these settings choose.
    pub fn library(&self) -> Library {
        match self.recordings.trim() {
            "" => Library::find(),
            path => Library::at(PathBuf::from(path)),
        }
    }
}

impl Section for SunbirdSettings {
    const NAME: &'static str = "sunbird";

    fn descriptors() -> Vec<SettingDescriptor> {
        vec![
            SettingDescriptor::new(
                Self::NAME,
                "enabled",
                "Discord sources",
                SettingKind::Toggle,
            )
            .with_description(
                "Offer voices, streams and cameras of the current call. Needs Discord \
                     Phoenix with Sunbird and the Rizzy Deck Passthrough plugin.",
            )
            .with_keywords(["discord", "sunbird", "go live", "voice"]),
            SettingDescriptor::new(
                Self::NAME,
                "recordings",
                "Call recordings",
                SettingKind::Path { directory: true },
            )
            .with_description(
                "Folder of the Discord Call Recorder. Empty uses the one it is set to.",
            )
            .with_keywords(["discord", "recorder", "library"]),
        ]
    }
}
