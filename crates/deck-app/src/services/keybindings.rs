//! Which global shortcut each command has.
//!
//! A command comes with a default shortcut or none, and the user's choice in [`Keybindings`] wins
//! over it. The palette is the exception: its shortcut is a setting of the palette, so that there
//! is one place for it.

use crate::commands::TOGGLE_PALETTE;
use deck_core::command::Command;
use deck_core::settings::{Section, SettingDescriptor, SettingsError, SettingsStore};
use deck_core::shortcut::Shortcut;
use deck_palette::PaletteSettings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The user's choice for one command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Binding {
    /// No shortcut, even if the command has a default one.
    Unbound,
    /// This one.
    Keys(Shortcut),
    /// Something this version cannot read. It is kept, and the default applies.
    Unreadable(String),
}

impl From<String> for Binding {
    fn from(text: String) -> Self {
        if text.trim().is_empty() {
            return Self::Unbound;
        }
        match text.parse() {
            Ok(shortcut) => Self::Keys(shortcut),
            Err(_) => Self::Unreadable(text),
        }
    }
}

impl From<Binding> for String {
    fn from(binding: Binding) -> Self {
        match binding {
            Binding::Unbound => Self::new(),
            Binding::Keys(shortcut) => shortcut.to_string(),
            Binding::Unreadable(text) => text,
        }
    }
}

/// The section "keybindings" of the settings: the user's shortcuts by command id. An empty text
/// means none.
///
/// It has no descriptors, because the generated settings page cannot know the commands; the
/// Shortcuts page shows it. Change it through [`super::Shortcuts::bind`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keybindings {
    /// The choices that differ from the default.
    pub commands: BTreeMap<String, Binding>,
}

impl Section for Keybindings {
    const NAME: &'static str = "keybindings";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

/// The shortcuts in force: the user's choices over the defaults.
#[derive(Debug, Clone, Default)]
pub struct Bindings {
    chosen: Keybindings,
    palette: Option<Shortcut>,
}

impl Bindings {
    /// Reads them from the settings.
    pub fn load(settings: &SettingsStore) -> Self {
        Self {
            chosen: settings.get(),
            palette: settings.get::<PaletteSettings>().toggle_shortcut,
        }
    }

    /// The shortcut of this command.
    pub fn of(&self, command: &Command) -> Option<Shortcut> {
        self.resolve(command.id.as_str(), command.default_shortcut)
    }

    /// The shortcut of the command with this id and default.
    pub fn resolve(&self, id: &str, default: Option<Shortcut>) -> Option<Shortcut> {
        if id == TOGGLE_PALETTE {
            return self.palette;
        }
        match self.chosen.commands.get(id) {
            Some(Binding::Unbound) => None,
            Some(Binding::Keys(shortcut)) => Some(*shortcut),
            Some(Binding::Unreadable(_)) | None => default,
        }
    }

    /// Whether the user chose the shortcut of this command, or chose none.
    pub fn is_chosen(&self, command: &Command) -> bool {
        if command.id.as_str() == TOGGLE_PALETTE {
            return self.palette != PaletteSettings::default().toggle_shortcut;
        }
        self.chosen.commands.contains_key(command.id.as_str())
    }
}

/// Stores the user's choices, those of the commands other than the palette in one step. `None`
/// takes a choice back, so that the default applies again.
pub(super) fn store(
    settings: &SettingsStore,
    choices: Vec<(Command, Option<Binding>)>,
) -> Result<(), SettingsError> {
    let (palette, others): (Vec<_>, Vec<_>) = choices
        .into_iter()
        .partition(|(command, _)| command.id.as_str() == TOGGLE_PALETTE);
    if !others.is_empty() {
        settings.update::<Keybindings>(|bindings| {
            for (command, choice) in others {
                choose(bindings, &command, choice);
            }
        })?;
    }
    for (_, choice) in palette {
        let shortcut = match choice {
            None => PaletteSettings::default().toggle_shortcut,
            Some(Binding::Keys(shortcut)) => Some(shortcut),
            Some(_) => None,
        };
        settings.update::<PaletteSettings>(|palette| palette.toggle_shortcut = shortcut)?;
    }
    Ok(())
}

/// The shortcuts that were settings of the soundboard before its commands had them.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct OldSoundboard {
    #[serde(with = "deck_core::shortcut::optional")]
    stop_all_shortcut: Option<Shortcut>,
    #[serde(with = "deck_core::shortcut::optional")]
    next_board_shortcut: Option<Shortcut>,
    #[serde(with = "deck_core::shortcut::optional")]
    previous_board_shortcut: Option<Shortcut>,
}

impl Section for OldSoundboard {
    const NAME: &'static str = "soundboard";

    fn descriptors() -> Vec<SettingDescriptor> {
        Vec::new()
    }
}

/// Moves the shortcuts out of the soundboard's settings to its commands. One that the user gave the
/// command as well stays, and so do keys that another command has.
pub(super) fn adopt_soundboard_shortcuts(settings: &SettingsStore) {
    let old: OldSoundboard = settings.get();
    let old = [
        ("soundboard.stop_all", old.stop_all_shortcut),
        ("soundboard.board.next", old.next_board_shortcut),
        ("soundboard.board.previous", old.previous_board_shortcut),
    ];
    if old.iter().all(|(_, shortcut)| shortcut.is_none()) {
        return;
    }
    let moved = settings.update::<Keybindings>(|bindings| {
        for (command, shortcut) in old {
            let Some(shortcut) = shortcut else { continue };
            let keys = Binding::Keys(shortcut);
            if !bindings.commands.values().any(|other| *other == keys) {
                bindings.commands.entry(command.into()).or_insert(keys);
            }
        }
    });
    let result = moved.and_then(|()| settings.set(&OldSoundboard::default()));
    if let Err(error) = result {
        log::error!("the shortcuts of the soundboard were not moved to its commands: {error}");
    }
}

fn choose(bindings: &mut Keybindings, command: &Command, choice: Option<Binding>) {
    // The default as an explicit choice would no longer follow a change of the default.
    let is_default = match &choice {
        None => true,
        Some(Binding::Keys(shortcut)) => command.default_shortcut == Some(*shortcut),
        Some(Binding::Unbound) => command.default_shortcut.is_none(),
        Some(Binding::Unreadable(_)) => false,
    };
    let id = command.id.to_string();
    match choice {
        Some(choice) if !is_default => bindings.commands.insert(id, choice),
        _ => bindings.commands.remove(&id),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::toml;

    fn keys(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    fn settings() -> SettingsStore {
        let settings = SettingsStore::in_memory();
        settings.register::<Keybindings>();
        settings.register::<PaletteSettings>();
        settings
    }

    #[test]
    fn a_choice_wins_over_the_default() {
        let settings = settings();
        let record = Command::new("recorder.toggle", "Record").with_shortcut(keys("Ctrl+F9"));
        let mark = Command::new("recorder.mark", "Mark");
        let shortcut = |command| Bindings::load(&settings).of(command);
        assert_eq!(shortcut(&record), Some(keys("Ctrl+F9")));
        assert_eq!(shortcut(&mark), None);

        store(
            &settings,
            vec![(record.clone(), Some(Binding::Keys(keys("Ctrl+F10"))))],
        )
        .unwrap();
        store(
            &settings,
            vec![(mark.clone(), Some(Binding::Keys(keys("Ctrl+F11"))))],
        )
        .unwrap();
        assert_eq!(shortcut(&record), Some(keys("Ctrl+F10")));
        assert_eq!(shortcut(&mark), Some(keys("Ctrl+F11")));
        assert!(Bindings::load(&settings).is_chosen(&record));

        store(&settings, vec![(record.clone(), Some(Binding::Unbound))]).unwrap();
        assert_eq!(shortcut(&record), None);
        store(&settings, vec![(record.clone(), None)]).unwrap();
        assert_eq!(shortcut(&record), Some(keys("Ctrl+F9")));
        store(&settings, vec![(mark.clone(), Some(Binding::Unbound))]).unwrap();
        assert_eq!(settings.get::<Keybindings>(), Keybindings::default());
    }

    #[test]
    fn the_palette_keeps_its_shortcut_in_its_own_settings() {
        let settings = settings();
        let palette = Command::new(TOGGLE_PALETTE, "Toggle Palette");
        let default = PaletteSettings::default().toggle_shortcut;
        assert_eq!(Bindings::load(&settings).of(&palette), default);
        store(
            &settings,
            vec![(palette.clone(), Some(Binding::Keys(keys("Ctrl+F1"))))],
        )
        .unwrap();
        let stored = settings.get::<PaletteSettings>().toggle_shortcut;
        assert_eq!(stored, Some(keys("Ctrl+F1")));
        assert_eq!(settings.get::<Keybindings>(), Keybindings::default());
        store(&settings, vec![(palette.clone(), None)]).unwrap();
        assert_eq!(Bindings::load(&settings).of(&palette), default);
    }

    #[test]
    fn the_shortcuts_of_the_soundboard_move_to_its_commands_once() {
        let settings = settings();
        settings.register::<deck_soundboard::SoundboardSettings>();
        let volume = |settings: &SettingsStore| {
            let soundboard: deck_soundboard::SoundboardSettings = settings.get();
            soundboard.volume
        };
        (settings.update::<deck_soundboard::SoundboardSettings>(|all| all.volume = 0.5)).unwrap();
        let old = OldSoundboard {
            stop_all_shortcut: Some(keys("Ctrl+F12")),
            next_board_shortcut: Some(keys("Ctrl+F11")),
            previous_board_shortcut: Some(keys("Ctrl+F10")),
        };
        settings.set(&old).unwrap();
        let chosen = |command: &str| {
            let bindings: Keybindings = settings.get();
            bindings.commands.get(command).cloned()
        };
        settings
            .update::<Keybindings>(|bindings| {
                let taken = Binding::Keys(keys("Ctrl+F10"));
                bindings.commands.insert("recorder.mark".into(), taken);
                let own = Binding::Keys(keys("Ctrl+F1"));
                bindings
                    .commands
                    .insert("soundboard.board.next".into(), own);
            })
            .unwrap();
        adopt_soundboard_shortcuts(&settings);
        let is = |text| Some(Binding::Keys(keys(text)));
        assert_eq!(chosen("soundboard.stop_all"), is("Ctrl+F12"));
        assert_eq!(chosen("soundboard.board.next"), is("Ctrl+F1"));
        assert_eq!(chosen("soundboard.board.previous"), None);
        assert_eq!(volume(&settings), 0.5);

        // What the user removes afterwards does not come back.
        settings.set(&Keybindings::default()).unwrap();
        adopt_soundboard_shortcuts(&settings);
        assert_eq!(chosen("soundboard.stop_all"), None);
    }

    #[test]
    fn what_cannot_be_read_is_kept() {
        let text =
            "[commands]\n\"a.b\" = \"Ctrl+Nonsense\"\n\"c.d\" = \"\"\n\"e.f\" = \"Ctrl+F5\"\n";
        let bindings: Keybindings = toml::from_str(text).unwrap();
        assert_eq!(
            bindings.commands["a.b"],
            Binding::Unreadable("Ctrl+Nonsense".into())
        );
        assert_eq!(bindings.commands["c.d"], Binding::Unbound);
        assert_eq!(bindings.commands["e.f"], Binding::Keys(keys("Ctrl+F5")));
        let again: Keybindings = toml::from_str(&toml::to_string(&bindings).unwrap()).unwrap();
        assert_eq!(again, bindings);
    }
}
