//! Names from before the soundpad was called the soundboard.
//!
//! Files, shortcuts and extensions of older versions say `soundpad` where this one says
//! `soundboard`. Whatever reads a stored name passes it through [`current`], so that the rest of the
//! program only knows the new ones. This is the one place that has the old name; what moves a file
//! or a table takes it from [`SOUNDPAD`].
//!
//! Files are rewritten with the new names when the application starts or, at the latest, when they
//! are saved next. The former ids still have to be understood for good: extensions of other people
//! use them, the desktop knows shortcuts by them, and a file may come back from a backup.

use crate::fs::{FsError, save_json};
use serde_json::Value;
use std::borrow::Cow;
use std::path::Path;

/// What the soundboard was called: its page, its section of the settings, its folder, and the first
/// segment of its commands and mixer channels.
pub const SOUNDPAD: &str = "soundpad";
/// What it is called now.
pub const SOUNDBOARD: &str = "soundboard";

/// What an id can be behind: the rows of the palette and the global shortcuts have these.
const KINDS: [&str; 2] = ["command:", "setting:"];

/// The name that something has now. A name that never changed is returned as it is.
///
/// Knows the ids of commands and settings, the patterns for them, the keys of mixer channels, the
/// rows of the palette, the ids of shortcuts, and the bare name.
///
/// ```
/// use deck_core::renamed::current;
///
/// assert_eq!(current("soundpad.stop_all"), "soundboard.stop_all");
/// assert_eq!(current("command:soundpad.open"), "command:soundboard.open");
/// assert_eq!(current("recorder.toggle"), "recorder.toggle");
/// ```
pub fn current(name: &str) -> Cow<'_, str> {
    replace(name, SOUNDPAD, SOUNDBOARD).map_or(Cow::Borrowed(name), Cow::Owned)
}

/// The name that something had before, if it was another one. The opposite of [`current`].
pub fn former(name: &str) -> Option<String> {
    replace(name, SOUNDBOARD, SOUNDPAD)
}

/// Gives the commands that a stored file runs the ids they have now, and saves the file if one had
/// a former id. `content` is what was read from it. Nothing else in the file changes. If it cannot
/// be saved it stays as it was, which is worth a log message and no more: the ids are also
/// understood as they are read, and the next start tries again.
///
/// A command is the text at the key `command` of an object, as in an
/// [`Invocation`](crate::command::Invocation). Its `args` belong to the command and stay.
pub fn update_commands(path: &Path, content: &mut Value) -> Result<bool, FsError> {
    let changed = replace_commands(content);
    if changed {
        save_json(path, content)?;
    }
    Ok(changed)
}

fn replace_commands(value: &mut Value) -> bool {
    let mut changed = false;
    match value {
        Value::Array(list) => {
            for value in list {
                changed |= replace_commands(value);
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                match (key.as_str(), value) {
                    ("args", _) => {}
                    ("command", Value::String(id)) => {
                        if let Cow::Owned(new) = current(id) {
                            *id = new;
                            changed = true;
                        }
                    }
                    (_, value) => changed |= replace_commands(value),
                }
            }
        }
        _ => {}
    }
    changed
}

/// What the application calls something now that it has named itself, such as the channel
/// "Soundboard (Microphone)", which was "(Stream)" before the microphone had a mix of its own. A name that
/// the user gave is returned as it is. The mixer has one channel for the soundboard by now; recordings,
/// shortcuts and macros still say these.
pub fn current_title(title: &str) -> &str {
    match title {
        "Soundpad" => "Soundboard",
        "Soundpad (Monitor)" | "Soundboard (Monitor)" => "Soundboard (Me)",
        "Soundpad (Stream)" | "Soundboard (Stream)" => "Soundboard (Microphone)",
        other => other,
    }
}

fn replace(name: &str, from: &str, to: &str) -> Option<String> {
    let kind = KINDS.into_iter().find(|kind| name.starts_with(kind));
    let kind = kind.unwrap_or_default();
    let rest = name[kind.len()..].strip_prefix(from)?;
    // Only as a whole segment.
    (rest.is_empty() || rest.starts_with(['.', ':'])).then(|| format!("{kind}{to}{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_titles_of_the_application_change() {
        for (old, new) in [
            ("(Monitor)", "Soundboard (Me)"),
            ("(Stream)", "Soundboard (Microphone)"),
        ] {
            assert_eq!(current_title(&format!("Soundpad {old}")), new);
            assert_eq!(current_title(&format!("Soundboard {old}")), new);
            assert_eq!(current_title(new), new);
        }
        assert_eq!(current_title("My Soundpad"), "My Soundpad");
        assert_eq!(current_title("Desktop"), "Desktop");
    }

    #[test]
    fn a_file_gets_the_new_ids_of_its_commands_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.json");
        let mut content = serde_json::json!({
            "from the future": [1.5],
            "name": "soundpad.play",
            "press": [{ "count": 2, "actions": [
                { "command": "soundpad.play", "args": { "command": "soundpad.sh" } },
                { "command": "recorder.toggle" }
            ] }]
        });
        let mut expected = content.clone();
        expected["press"][0]["actions"][0]["command"] = "soundboard.play".into();
        assert!(update_commands(&path, &mut content).unwrap());
        assert_eq!(content, expected);
        let saved: Value = crate::fs::load_json(&path).unwrap();
        assert_eq!(saved, expected);

        // Nothing is written when there is nothing to change.
        std::fs::remove_file(&path).unwrap();
        assert!(!update_commands(&path, &mut content).unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn names_change_as_whole_segments_only() {
        for (old, new) in [
            ("soundpad", "soundboard"),
            ("soundpad.*", "soundboard.*"),
            ("soundpad.play.3f-2_a", "soundboard.play.3f-2_a"),
            ("soundpad:sound.1", "soundboard:sound.1"),
            ("command:soundpad.stop_all", "command:soundboard.stop_all"),
            ("setting:soundpad.volume", "setting:soundboard.volume"),
        ] {
            assert_eq!(current(old), new);
            assert_eq!(current(new), new);
            assert_eq!(former(new).as_deref(), Some(old));
            assert_eq!(former(old), None);
        }
        for same in [
            "",
            "soundpads",
            "soundpad-x.y",
            "ext.soundpad.play",
            "macros:soundpad.play",
            "recorder.toggle",
        ] {
            assert_eq!(current(same), same);
            assert_eq!(former(same), None);
        }
    }
}
