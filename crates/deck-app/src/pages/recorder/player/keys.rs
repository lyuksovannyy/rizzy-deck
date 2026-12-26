//! What the [built-in keys](crate::builtin_keys) of the player do, in one table.
//!
//! The tooltips, the menus and the list of keys for arranging take theirs from it. The keys do nothing while
//! something else has the keyboard, such as the list or a slider.

use crate::builtin_keys::{self as all, BuiltinKey, Where};
use crate::ui::Keycaps;
use gpui_kit::{App, Keystroke};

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
    pub key: &'static BuiltinKey,
    pub when: When,
    pub press: Press,
}

const fn key(key: &'static BuiltinKey, when: When, press: Press) -> PlayerKey {
    PlayerKey { key, when, press }
}

/// All keys of the player.
#[rustfmt::skip]
pub const KEYS: &[PlayerKey] = &[
    key(&all::PLAY_RECORDING, When::Always, Press::Play),
    key(&all::SKIP_BACK, When::Watching, Press::Skip(-5)),
    key(&all::SKIP_FORWARD, When::Watching, Press::Skip(5)),
    key(&all::NUDGE_BACK, When::Watching, Press::Skip(-1)),
    key(&all::NUDGE_FORWARD, When::Watching, Press::Skip(1)),
    key(&all::PREVIOUS_PICTURE, When::Always, Press::Step(-1)),
    key(&all::NEXT_PICTURE, When::Always, Press::Step(1)),
    key(&all::GO_TO_START, When::Always, Press::Start),
    key(&all::GO_TO_END, When::Always, Press::End),
    key(&all::PREVIOUS_MARK, When::Always, Press::Mark(-1)),
    key(&all::NEXT_MARK, When::Always, Press::Mark(1)),
    key(&all::FIRST_VIDEO, When::Always, Press::Video(0)),
    key(&all::SECOND_VIDEO, When::Always, Press::Video(1)),
    key(&all::THIRD_VIDEO, When::Always, Press::Video(2)),
    key(&all::FOURTH_VIDEO, When::Always, Press::Video(3)),
    key(&all::FIFTH_VIDEO, When::Always, Press::Video(4)),
    key(&all::SIXTH_VIDEO, When::Always, Press::Video(5)),
    key(&all::SEVENTH_VIDEO, When::Always, Press::Video(6)),
    key(&all::EIGHTH_VIDEO, When::Always, Press::Video(7)),
    key(&all::NINTH_VIDEO, When::Always, Press::Video(8)),
    key(&all::ALL_VIDEOS, When::Watching, Press::All),
    key(&all::MUTE_PLAYER, When::Watching, Press::Mute),
    key(&all::FULL_SCREEN, When::Always, Press::FullScreen),
    key(&all::MOVE_VIDEO_LEFT, When::Arranging, Press::Move(-1.0, 0.0)),
    key(&all::MOVE_VIDEO_RIGHT, When::Arranging, Press::Move(1.0, 0.0)),
    key(&all::MOVE_VIDEO_UP, When::Arranging, Press::Move(0.0, -1.0)),
    key(&all::MOVE_VIDEO_DOWN, When::Arranging, Press::Move(0.0, 1.0)),
    key(&all::MOVE_VIDEO_FAR_LEFT, When::Arranging, Press::Move(-10.0, 0.0)),
    key(&all::MOVE_VIDEO_FAR_RIGHT, When::Arranging, Press::Move(10.0, 0.0)),
    key(&all::MOVE_VIDEO_FAR_UP, When::Arranging, Press::Move(0.0, -10.0)),
    key(&all::MOVE_VIDEO_FAR_DOWN, When::Arranging, Press::Move(0.0, 10.0)),
    key(&all::SHRINK_VIDEO, When::Arranging, Press::Resize(-10.0)),
    key(&all::ENLARGE_VIDEO, When::Arranging, Press::Resize(10.0)),
    key(&all::ENLARGE_VIDEO_TOO, When::Arranging, Press::Resize(10.0)),
    key(&all::STEP_BACK, When::Always, Press::Back),
];

/// What was pressed, with exactly these modifiers.
pub fn pressed(keystroke: &Keystroke, is_arranging: bool) -> Option<Press> {
    let now = if is_arranging {
        When::Arranging
    } else {
        When::Watching
    };
    let mut works = (KEYS.iter()).filter(|row| row.when == When::Always || row.when == now);
    let found = works.find(|row| row.key.pressed(keystroke))?;
    Some(found.press)
}

/// The first key that does this.
pub fn key_of(press: Press) -> Option<&'static BuiltinKey> {
    let row = KEYS.iter().find(|row| row.press == press)?;
    Some(row.key)
}

/// A title with the key that does the same, for a tooltip: "Mute (M)".
pub fn hint(title: &str, press: Press, cx: &App) -> String {
    match key_of(press).and_then(|key| key.hint(cx)) {
        Some(keys) => format!("{title} ({keys})"),
        None => title.to_owned(),
    }
}

/// What the keys do that only work while the videos are arranged, those for the same in one line.
pub fn for_arranging() -> Vec<(&'static str, Vec<Keycaps>)> {
    let mut lines: Vec<(&'static str, Vec<Keycaps>)> = Vec::new();
    for key in all::ALL.iter().filter(|key| key.place == Where::Arranging) {
        let caps = Keycaps::parse(key.keys).at(key.place);
        match lines.iter_mut().find(|(title, _)| *title == key.title) {
            Some((_, keys)) => keys.push(caps),
            None => lines.push((key.title, vec![caps])),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_key_does_one_thing() {
        for (index, row) in KEYS.iter().enumerate() {
            let shortcut = row.key.shortcut();
            assert!(shortcut.is_some(), "{}", row.key.keys);
            let mut others = KEYS[index + 1..].iter();
            let clash = others.find(|other| {
                let together = row.when == other.when
                    || When::Always == row.when
                    || When::Always == other.when;
                together && other.key.shortcut() == shortcut
            });
            assert_eq!(clash, None, "{}", row.key.keys);
        }
    }

    #[test]
    fn the_player_has_the_keys_of_the_list_and_no_others() {
        let places = [Where::Player, Where::Arranging];
        let listed = all::ALL.iter().filter(|key| places.contains(&key.place));
        let used: Vec<_> = KEYS.iter().map(|row| row.key).collect();
        assert_eq!(listed.copied().collect::<Vec<_>>().len(), used.len());
        for row in KEYS {
            assert!(all::ALL.contains(&row.key), "{}", row.key.keys);
            let is_arranging = row.key.place == Where::Arranging;
            assert_eq!(
                row.when == When::Arranging,
                is_arranging,
                "{}",
                row.key.keys
            );
        }
        // Nobody else reads keys there.
        let sources = [
            include_str!("mod.rs"),
            include_str!("stage.rs"),
            include_str!("tracks.rs"),
            include_str!("transport.rs"),
            include_str!("actions.rs"),
        ];
        for source in sources {
            assert!(!source.contains("keystroke.key"));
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
        assert_eq!(press("m", false), Some(Press::Mute));
        assert_eq!(press("m", true), None, "its button is not there");
        assert_eq!(press("up", false), None);
        assert_eq!(press("ctrl-f", false), None);
        assert_eq!(key_of(Press::Mute).unwrap().keys, "M");
    }
}
