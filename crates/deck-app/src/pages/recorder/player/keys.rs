//! The keys of the player, in one table.
//!
//! The tooltips take theirs from it. They do nothing while
//! something else has the keyboard, such as the list or a slider.

use crate::keys;
use deck_core::platform::Platform;
use gpui_kit::Keystroke;

/// What a key does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Press {
    /// Plays or pauses.
    Play,
    /// Goes so many seconds forward, or back.
    Skip(i32),
    /// Goes so many pictures forward, or back.
    Step(i32),
    Start,
    End,
    /// Goes to the next mark, or the one before.
    Mark(i32),
    /// Shows the video with this rank alone; while arranging, selects it.
    Video(usize),
    /// Shows all videos.
    All,
    Mute,
    FullScreen,
    /// Moves the selected video by so much of the stage.
    Move(f32, f32),
    /// Makes the selected video wider by so much of the stage.
    Resize(f32),
    /// One step back: a drag, the selection, arranging, full screen, one video.
    Back,
}

/// When a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    Watching,
    /// While the videos of a custom layout are moved.
    Arranging,
}

/// One row of the table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerKey {
    /// As they are written: "Shift+Left".
    pub keys: &'static str,
    /// What they do.
    pub title: &'static str,
    pub when: When,
    pub press: Press,
}

const fn key(keys: &'static str, title: &'static str, when: When, press: Press) -> PlayerKey {
    PlayerKey {
        keys,
        title,
        when,
        press,
    }
}

/// All keys of the player.
#[rustfmt::skip]
pub const KEYS: &[PlayerKey] = &[
    key("Space", "Play or pause", When::Always, Press::Play),
    key("Left", "Back 5 s", When::Watching, Press::Skip(-5)),
    key("Right", "Forward 5 s", When::Watching, Press::Skip(5)),
    key("Shift+Left", "Back 1 s", When::Watching, Press::Skip(-1)),
    key("Shift+Right", "Forward 1 s", When::Watching, Press::Skip(1)),
    key("Comma", "Previous picture", When::Always, Press::Step(-1)),
    key("Period", "Next picture", When::Always, Press::Step(1)),
    key("Home", "Go to the start", When::Always, Press::Start),
    key("End", "Go to the end", When::Always, Press::End),
    key("P", "Previous mark", When::Always, Press::Mark(-1)),
    key("N", "Next mark", When::Always, Press::Mark(1)),
    key("1", "Show only video 1", When::Always, Press::Video(0)),
    key("2", "Show only video 2", When::Always, Press::Video(1)),
    key("3", "Show only video 3", When::Always, Press::Video(2)),
    key("4", "Show only video 4", When::Always, Press::Video(3)),
    key("5", "Show only video 5", When::Always, Press::Video(4)),
    key("6", "Show only video 6", When::Always, Press::Video(5)),
    key("7", "Show only video 7", When::Always, Press::Video(6)),
    key("8", "Show only video 8", When::Always, Press::Video(7)),
    key("9", "Show only video 9", When::Always, Press::Video(8)),
    key("0", "Show all videos", When::Watching, Press::All),
    key("M", "Mute", When::Always, Press::Mute),
    key("F", "Full screen", When::Always, Press::FullScreen),
    key("Left", "Move left", When::Arranging, Press::Move(-1.0, 0.0)),
    key("Right", "Move right", When::Arranging, Press::Move(1.0, 0.0)),
    key("Up", "Move up", When::Arranging, Press::Move(0.0, -1.0)),
    key("Down", "Move down", When::Arranging, Press::Move(0.0, 1.0)),
    key("Shift+Left", "Move far left", When::Arranging, Press::Move(-10.0, 0.0)),
    key("Shift+Right", "Move far right", When::Arranging, Press::Move(10.0, 0.0)),
    key("Shift+Up", "Move far up", When::Arranging, Press::Move(0.0, -10.0)),
    key("Shift+Down", "Move far down", When::Arranging, Press::Move(0.0, 10.0)),
    key("Minus", "Make smaller", When::Arranging, Press::Resize(-10.0)),
    key("Equal", "Make larger", When::Arranging, Press::Resize(10.0)),
    key("Shift+Equal", "Make larger", When::Arranging, Press::Resize(10.0)),
    key("Escape", "One step back", When::Always, Press::Back),
];

/// What was pressed, with exactly these modifiers.
pub fn pressed(keystroke: &Keystroke, is_arranging: bool) -> Option<Press> {
    let pressed = keys::shortcut_of(keystroke)?;
    let now = if is_arranging {
        When::Arranging
    } else {
        When::Watching
    };
    let mut works = (KEYS.iter()).filter(|key| key.when == When::Always || key.when == now);
    let found = works.find(|key| keys::parse(key.keys) == Some(pressed))?;
    Some(found.press)
}

/// A title with the key that does the same, for a tooltip: "Mute (M)".
pub fn hint(title: &str, press: Press) -> String {
    let key = KEYS.iter().find(|key| key.press == press);
    match key.and_then(|key| keys::parse(key.keys)) {
        Some(keys) => format!("{title} ({})", keys.display_for(Platform::current())),
        None => title.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_key_does_one_thing() {
        for (index, key) in KEYS.iter().enumerate() {
            let shortcut = keys::parse(key.keys);
            assert!(shortcut.is_some(), "{}", key.keys);
            let mut others = KEYS[index + 1..].iter();
            let clash = others.find(|other| {
                let together = key.when == other.when
                    || When::Always == key.when
                    || When::Always == other.when;
                together && keys::parse(other.keys) == shortcut
            });
            assert_eq!(clash, None, "{}", key.keys);
        }
    }

    #[test]
    fn keys_are_read_as_they_are_pressed() {
        let press = |key: &'static str, is_arranging| {
            pressed(&Keystroke::parse(key).unwrap(), is_arranging)
        };
        assert_eq!(press("space", false), Some(Press::Play));
        assert_eq!(press(",", false), Some(Press::Step(-1)));
        assert_eq!(press("3", true), Some(Press::Video(2)));
        assert_eq!(press("shift-left", false), Some(Press::Skip(-1)));
        assert_eq!(press("shift-left", true), Some(Press::Move(-10.0, 0.0)));
        assert_eq!(press("+", true), Some(Press::Resize(10.0)));
        assert_eq!(press("up", false), None);
        assert_eq!(press("ctrl-f", false), None);
        assert_eq!(hint("Mute", Press::Mute), "Mute (M)");
    }
}
