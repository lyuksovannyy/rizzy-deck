//! What is not finished and off for everybody who does not know of it, and a way back from what is new.

use deck_core::settings::{Section, SettingDescriptor};
use serde::{Deserialize, Serialize};

/// The section "experimental" of the settings file. The settings screen does not have it, and it
/// counts from the next start on. `docs/ROADMAP.md` says what each of them is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExperimentalSettings {
    /// Voices, cameras and streams of a Discord call through the Sunbird plugin. While this is off,
    /// nothing waits for the plugin, and nothing in the application speaks of it.
    pub discord: bool,
    /// On Wayland, a surface over each screen that is always there, in which radial menus appear at once. It is on
    /// unless somebody finds that a full screen game suffers from it. See `shell/overlay/host.rs`.
    pub overlay_surface: bool,
}

impl Default for ExperimentalSettings {
    fn default() -> Self {
        Self {
            discord: false,
            overlay_surface: true,
        }
    }
}

impl Section for ExperimentalSettings {
    const NAME: &'static str = "experimental";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}
