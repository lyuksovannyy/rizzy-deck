//! The `soundpad` section of the settings.

use crate::library::ImportMode;
use crate::model::{PlayMode, Targets};
use crate::player::{MAX_VOICES, PlayerConfig};
use deck_core::prelude::{Section, SettingDescriptor, Shortcut};
use deck_core::settings::SettingKind;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// What the user can choose about the soundpad.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundpadSettings {
    /// Linear gain of everything.
    pub volume: f64,
    /// Linear gain of what the user hears.
    pub monitor_volume: f64,
    /// Linear gain of what others hear.
    pub microphone_volume: f64,
    /// Sounds that can play at once.
    pub max_voices: u32,
    /// Starting a sound stops the others.
    pub exclusive: bool,
    /// The mode of newly imported sounds.
    pub default_mode: PlayMode,
    /// The outputs of newly imported sounds.
    pub default_targets: Targets,
    /// Copy imported files into the library, or link to them.
    pub import_mode: ImportMode,
    /// Whether the shortcuts of sounds work.
    pub shortcuts: bool,
    /// Whether only the shortcuts of sounds on the open board work.
    pub current_board_only: bool,
    /// Stops everything.
    #[serde(with = "deck_core::shortcut::optional")]
    pub stop_all_shortcut: Option<Shortcut>,
    /// Opens the next board.
    #[serde(with = "deck_core::shortcut::optional")]
    pub next_board_shortcut: Option<Shortcut>,
    /// Opens the previous board.
    #[serde(with = "deck_core::shortcut::optional")]
    pub previous_board_shortcut: Option<Shortcut>,
    /// Sounds up to this many seconds are kept in memory. Read at start-up.
    pub memory_seconds: u32,
    /// Megabytes of decoded sounds to keep. Read at start-up.
    pub cache_megabytes: u32,
}

impl Default for SoundpadSettings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            monitor_volume: 1.0,
            microphone_volume: 1.0,
            max_voices: 32,
            exclusive: false,
            default_mode: PlayMode::default(),
            default_targets: Targets::default(),
            import_mode: ImportMode::default(),
            shortcuts: true,
            current_board_only: false,
            stop_all_shortcut: None,
            next_board_shortcut: None,
            previous_board_shortcut: None,
            memory_seconds: 30,
            cache_megabytes: 256,
        }
    }
}

impl SoundpadSettings {
    /// The configuration of a player at the mixer's rate.
    pub fn player_config(&self, sample_rate: u32) -> PlayerConfig {
        PlayerConfig {
            sample_rate,
            max_voices: self.max_voices as usize,
            memory_limit: Duration::from_secs(self.memory_seconds.into()),
            cache_bytes: (self.cache_megabytes as usize).saturating_mul(1 << 20),
            ..PlayerConfig::default()
        }
    }
}

impl Section for SoundpadSettings {
    const NAME: &'static str = "soundpad";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind, description| {
            SettingDescriptor::new(Self::NAME, key, title, kind).with_description(description)
        };
        let volume = || SettingKind::number(0.0, 2.0, 0.01);
        vec![
            new(
                "volume",
                "Soundpad volume",
                volume(),
                "The volume of every sound.",
            )
            .with_keywords(["soundboard", "loudness", "master"]),
            new(
                "monitor_volume",
                "Volume for me",
                volume(),
                "How loud you hear your sounds.",
            )
            .with_keywords(["soundboard", "headphones", "speakers", "monitor"]),
            new(
                "microphone_volume",
                "Volume for others",
                volume(),
                "How loud sounds are in your microphone.",
            )
            .with_keywords(["soundboard", "voice chat", "stream"]),
            new(
                "max_voices",
                "Sounds at once",
                SettingKind::number(1.0, MAX_VOICES as f64, 1.0),
                "When more are started, the oldest one stops.",
            )
            .with_keywords(["voices", "polyphony", "limit"]),
            new(
                "exclusive",
                "One sound at a time",
                SettingKind::Toggle,
                "Starting a sound stops the one that is playing.",
            )
            .with_keywords(["interrupt", "solo"]),
            new(
                "default_mode",
                "Mode of new sounds",
                SettingKind::choice([
                    ("overlap", "Overlap"),
                    ("restart", "Restart"),
                    ("toggle", "Play and stop"),
                    ("hold", "Play while held"),
                ]),
                "What pressing a newly added sound does.",
            )
            .with_keywords(["push to play", "toggle", "import"]),
            new(
                "default_targets",
                "Output of new sounds",
                SettingKind::choice([
                    ("both", "Me and others"),
                    ("monitor", "Only me"),
                    ("microphone", "Only others"),
                ]),
                "Who hears a newly added sound.",
            )
            .with_keywords(["microphone", "headphones", "import"]),
            new(
                "import_mode",
                "Adding files",
                SettingKind::choice([
                    ("copy", "Copy into the library"),
                    ("link", "Use the original file"),
                ]),
                "Copies keep working when the original is moved or deleted.",
            )
            .with_keywords(["import", "storage"]),
            new(
                "shortcuts",
                "Sound shortcuts",
                SettingKind::Toggle,
                "Play sounds with their global shortcuts.",
            )
            .with_keywords(["hotkeys", "keybinds"]),
            new(
                "current_board_only",
                "Shortcuts of the open board only",
                SettingKind::Toggle,
                "Ignore the shortcuts of sounds on other boards.",
            )
            .with_keywords(["hotkeys", "page"]),
            new(
                "stop_all_shortcut",
                "Stop all sounds",
                SettingKind::Shortcut,
                "Silences the soundpad.",
            )
            .with_keywords(["hotkey", "panic", "silence"]),
            new(
                "next_board_shortcut",
                "Next board",
                SettingKind::Shortcut,
                "Opens the next soundpad board.",
            )
            .with_keywords(["hotkey", "page"]),
            new(
                "previous_board_shortcut",
                "Previous board",
                SettingKind::Shortcut,
                "Opens the previous soundpad board.",
            )
            .with_keywords(["hotkey", "page"]),
            new(
                "memory_seconds",
                "Keep in memory up to",
                SettingKind::number_in(1.0, 300.0, 1.0, "s"),
                "Longer sounds are read while they play. Applies after a restart.",
            )
            .with_keywords(["ram", "stream", "cache"]),
            new(
                "cache_megabytes",
                "Memory for sounds",
                SettingKind::number_in(16.0, 4096.0, 16.0, "MB"),
                "How much memory loaded sounds may take. Applies after a restart.",
            )
            .with_keywords(["ram", "cache"]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::prelude::SettingsStore;

    #[test]
    fn the_section_works_with_the_store() {
        let store = SettingsStore::in_memory();
        store.register::<SoundpadSettings>();
        assert_eq!(store.get::<SoundpadSettings>(), SoundpadSettings::default());
        // Every descriptor names a field, and its choices are values of that field.
        for descriptor in SoundpadSettings::descriptors() {
            assert!(
                store.get_value(&descriptor.id).is_some(),
                "{}",
                descriptor.id
            );
            if let SettingKind::Choice { options } = descriptor.kind {
                for (value, _) in options {
                    store.set_value(&descriptor.id, value).unwrap();
                }
            }
        }
        store
            .set_value("soundpad.stop_all_shortcut", "Ctrl+F12")
            .unwrap();
        store.set_value("soundpad.default_mode", "hold").unwrap();
        let settings = store.get::<SoundpadSettings>();
        assert_eq!(settings.stop_all_shortcut, "Ctrl+F12".parse().ok());
        assert_eq!(settings.default_mode, PlayMode::Hold);
    }
}
