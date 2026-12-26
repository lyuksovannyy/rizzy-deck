//! Settings from before something was [renamed], brought up to date when the application starts.
//!
//! The files of the other parts are read with the new names where they are loaded; only the
//! settings name things of several parts.

use super::keybindings::Keybindings;
use deck_core::renamed;
use deck_core::settings::{SettingsError, SettingsStore};
use deck_palette::PaletteSettings;

/// Moves the section of the soundboard, and rewrites the ids that other sections store. Call it
/// before anything reads them. A second call finds nothing to do.
pub(super) fn bring_up_to_date(settings: &SettingsStore) {
    settings.rename_section(renamed::SOUNDPAD, renamed::SOUNDBOARD);
    for result in [rename_shortcuts(settings), rename_aliases(settings)] {
        if let Err(error) = result {
            // The old ids do no harm where they are, and the next start tries again.
            log::error!("a setting could not be brought up to date: {error}");
        }
    }
}

fn is_old(id: &str) -> bool {
    *renamed::current(id) != *id
}

/// The shortcuts that the user chose for commands.
fn rename_shortcuts(settings: &SettingsStore) -> Result<(), SettingsError> {
    // Not written without need: that would also change what cannot be read to its default.
    let bindings: Keybindings = settings.get();
    if !bindings.commands.keys().any(|id| is_old(id)) {
        return Ok(());
    }
    settings.update::<Keybindings>(|bindings| {
        for (id, keys) in std::mem::take(&mut bindings.commands) {
            if is_old(&id) {
                // What the user chose since goes first.
                let id = renamed::current(&id).into_owned();
                bindings.commands.entry(id).or_insert(keys);
            } else {
                bindings.commands.insert(id, keys);
            }
        }
    })
}

/// The short names for rows of the palette.
fn rename_aliases(settings: &SettingsStore) -> Result<(), SettingsError> {
    let palette: PaletteSettings = settings.get();
    if !palette.aliases.iter().any(|alias| is_old(&alias.item)) {
        return Ok(());
    }
    settings.update::<PaletteSettings>(|palette| {
        for alias in &mut palette.aliases {
            alias.item = renamed::current(&alias.item).into_owned();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::keybindings::{Binding, adopt_soundboard_shortcuts};
    use super::*;
    use deck_core::paths::Paths;
    use deck_core::{fs, toml};
    use deck_soundboard::SoundboardSettings;

    const OLD: &str = r#"
[soundpad]
volume = 0.5
stop_all_shortcut = "Ctrl+F12"
of_a_newer_version = 1

[keybindings.commands]
"soundpad.board.next" = "Ctrl+F1"
"soundpad.play.3f" = ""
"soundboard.pause" = "Ctrl+F3"
"soundpad.pause" = "Ctrl+F4"
"recorder.toggle" = "Ctrl+F9"

[palette]
max_results = 7

[[palette.aliases]]
alias = "quiet"
item = "command:soundpad.stop_all"

[[palette.aliases]]
alias = "loud"
item = "setting:soundpad.volume"

[[palette.aliases]]
alias = "rec"
item = "command:recorder.toggle"
"#;

    #[test]
    fn settings_with_the_old_names_keep_working() {
        let folder = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(folder.path());
        fs::write_atomic(paths.settings_file(), OLD).unwrap();
        // The second time from what the first one saved.
        for _ in 0..2 {
            let settings = SettingsStore::open(&paths).unwrap();
            bring_up_to_date(&settings);
            adopt_soundboard_shortcuts(&settings);
            assert_eq!(settings.get::<SoundboardSettings>().volume, 0.5);
            let bindings: Keybindings = settings.get();
            let keys = |text: &str| Binding::Keys(text.parse().unwrap());
            let expected = [
                ("recorder.toggle", keys("Ctrl+F9")),
                ("soundboard.board.next", keys("Ctrl+F1")),
                ("soundboard.pause", keys("Ctrl+F3")),
                ("soundboard.play.3f", Binding::Unbound),
                ("soundboard.stop_all", keys("Ctrl+F12")),
            ];
            let expected = expected.map(|(id, keys)| (id.to_owned(), keys));
            assert_eq!(bindings.commands, expected.into());
            let palette: PaletteSettings = settings.get();
            assert_eq!(palette.max_results, 7);
            let items: Vec<_> = palette.aliases.into_iter().map(|a| a.item).collect();
            let expected = [
                "command:soundboard.stop_all",
                "setting:soundboard.volume",
                "command:recorder.toggle",
            ];
            assert_eq!(items, expected);
            settings.save().unwrap();
        }
        let saved = std::fs::read_to_string(paths.settings_file()).unwrap();
        assert!(!saved.contains("soundpad"), "{saved}");
        let table: toml::Table = toml::from_str(&saved).unwrap();
        assert_eq!(
            table["soundboard"]["of_a_newer_version"].as_integer(),
            Some(1)
        );
    }

    #[test]
    fn settings_of_today_are_not_touched() {
        let settings = SettingsStore::in_memory();
        bring_up_to_date(&settings);
        assert!(!settings.is_dirty());
    }
}
