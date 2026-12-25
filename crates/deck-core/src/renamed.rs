//! Names from before the soundpad was called the soundboard.
//!
//! Files, shortcuts and extensions of older versions say `soundpad` where this one says
//! `soundboard`. Whatever reads a stored name passes it through [`current`], so that the rest of the
//! program only knows the new ones. This is the one place that has the old name; what moves a file
//! or a table takes it from [`SOUNDPAD`].

use std::borrow::Cow;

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

/// What the application calls something now that it has named itself, such as the channel
/// "Soundboard (Stream)". A name that the user gave is returned as it is.
pub fn current_title(title: &str) -> &str {
    match title {
        "Soundpad" => "Soundboard",
        "Soundpad (Monitor)" => "Soundboard (Monitor)",
        "Soundpad (Stream)" => "Soundboard (Stream)",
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
        assert_eq!(current_title("Soundpad (Stream)"), "Soundboard (Stream)");
        assert_eq!(current_title("My Soundpad"), "My Soundpad");
        assert_eq!(current_title("Desktop"), "Desktop");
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
