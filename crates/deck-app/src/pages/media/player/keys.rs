//! What the [built-in keys](crate::builtin_keys) of the player do, in one table.
//!
//! The tooltips, the menus and the list of keys for arranging take theirs from it. The keys do nothing while
//! something else has the keyboard, such as the list or a slider.

use super::texts::TextAct;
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
    /// One step back: a drag, what is selected, arranging, full screen, one video, editing.
    Back,
    /// Begins editing, or ends it.
    Edit,
    /// Lets what is kept begin with the picture that is shown.
    SetStart,
    /// Lets it end after that picture.
    SetEnd,
    ClearTrim,
    Undo,
    Redo,
    /// Shows less of the time at once, or more.
    Zoom(bool),
    SaveVersion,
    SaveAs,
    /// Puts a text on the video.
    AddText,
    /// Moves the selected text by so many pixels of its video.
    MoveText(f32, f32),
    /// Does this with the selected text.
    Text(TextAct),
}

/// When a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    /// While no videos are moved.
    Watching,
    /// The same, unless a text is selected, which has these keys then.
    Going,
    /// While something is edited, and no videos are moved.
    Editing,
    /// The same, with a text that is selected.
    OnText,
    /// While the videos of a custom layout are moved.
    Arranging,
}

impl When {
    /// Whether keys of this kind work now, which is one of those that say what is done.
    fn is_on(self, now: Self) -> bool {
        match self {
            Self::Always => true,
            Self::Watching => now != Self::Arranging,
            Self::Going => matches!(now, Self::Watching | Self::Editing),
            Self::Editing => matches!(now, Self::Editing | Self::OnText),
            Self::OnText | Self::Arranging => self == now,
        }
    }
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
    key(&all::SKIP_BACK, When::Going, Press::Skip(-5)),
    key(&all::SKIP_FORWARD, When::Going, Press::Skip(5)),
    key(&all::NUDGE_BACK, When::Going, Press::Skip(-1)),
    key(&all::NUDGE_FORWARD, When::Going, Press::Skip(1)),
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
    key(&all::EDIT_RECORDING, When::Watching, Press::Edit),
    key(&all::SAVE_COPY, When::Watching, Press::SaveAs),
    key(&all::SET_START, When::Editing, Press::SetStart),
    key(&all::SET_END, When::Editing, Press::SetEnd),
    key(&all::CLEAR_TRIM, When::Editing, Press::ClearTrim),
    key(&all::SAVE_VERSION, When::Editing, Press::SaveVersion),
    key(&all::UNDO_EDIT, When::Editing, Press::Undo),
    key(&all::REDO_EDIT, When::Editing, Press::Redo),
    key(&all::REDO_EDIT_TOO, When::Editing, Press::Redo),
    key(&all::ZOOM_IN, When::Editing, Press::Zoom(true)),
    key(&all::ZOOM_IN_TOO, When::Editing, Press::Zoom(true)),
    key(&all::ZOOM_OUT, When::Editing, Press::Zoom(false)),
    key(&all::ADD_TEXT, When::Editing, Press::AddText),
    key(&all::TYPE_TEXT, When::OnText, Press::Text(TextAct::Type)),
    key(&all::MOVE_TEXT_LEFT, When::OnText, Press::MoveText(-1.0, 0.0)),
    key(&all::MOVE_TEXT_RIGHT, When::OnText, Press::MoveText(1.0, 0.0)),
    key(&all::MOVE_TEXT_UP, When::OnText, Press::MoveText(0.0, -1.0)),
    key(&all::MOVE_TEXT_DOWN, When::OnText, Press::MoveText(0.0, 1.0)),
    key(&all::MOVE_TEXT_FAR_LEFT, When::OnText, Press::MoveText(-10.0, 0.0)),
    key(&all::MOVE_TEXT_FAR_RIGHT, When::OnText, Press::MoveText(10.0, 0.0)),
    key(&all::MOVE_TEXT_FAR_UP, When::OnText, Press::MoveText(0.0, -10.0)),
    key(&all::MOVE_TEXT_FAR_DOWN, When::OnText, Press::MoveText(0.0, 10.0)),
    key(&all::START_TEXT, When::OnText, Press::Text(TextAct::StartHere)),
    key(&all::END_TEXT, When::OnText, Press::Text(TextAct::EndHere)),
    key(&all::RAISE_TEXT, When::OnText, Press::Text(TextAct::Raise)),
    key(&all::LOWER_TEXT, When::OnText, Press::Text(TextAct::Lower)),
    key(&all::DUPLICATE_TEXT, When::OnText, Press::Text(TextAct::Duplicate)),
    key(&all::DELETE_TEXT, When::OnText, Press::Text(TextAct::Delete)),
    key(&all::DELETE_TEXT_TOO, When::OnText, Press::Text(TextAct::Delete)),
];

/// What was pressed, with exactly these modifiers.
pub fn pressed(keystroke: &Keystroke, now: When) -> Option<Press> {
    let mut works = KEYS.iter().filter(|row| row.when.is_on(now));
    let found = works.find(|row| row.key.pressed(keystroke))?;
    Some(found.press)
}

/// The first key that does this.
pub fn key_of(press: Press) -> Option<&'static BuiltinKey> {
    let row = KEYS.iter().find(|row| row.press == press)?;
    Some(row.key)
}

/// What the first key that does this is said to do, for a button and a menu that have the same.
pub fn title_of(press: Press) -> &'static str {
    key_of(press).map_or("", |key| key.title)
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

    const NOW: [When; 4] = [When::Watching, When::Editing, When::OnText, When::Arranging];

    #[test]
    fn every_key_does_one_thing() {
        for (index, row) in KEYS.iter().enumerate() {
            let shortcut = row.key.shortcut();
            assert!(shortcut.is_some(), "{}", row.key.keys);
            let mut others = KEYS[index + 1..].iter();
            let clash = others.find(|other| {
                let mut all = NOW.into_iter();
                let together = all.any(|now| row.when.is_on(now) && other.when.is_on(now));
                together && other.key.shortcut() == shortcut
            });
            assert_eq!(clash, None, "{}", row.key.keys);
        }
    }

    #[test]
    fn the_player_has_the_keys_of_the_list_and_no_others() {
        let places = [
            Where::Player,
            Where::Arranging,
            Where::Editing,
            Where::OnText,
        ];
        let listed = all::ALL.iter().filter(|key| places.contains(&key.place));
        let used: Vec<_> = KEYS.iter().map(|row| row.key).collect();
        assert_eq!(listed.copied().collect::<Vec<_>>().len(), used.len());
        for row in KEYS {
            assert!(all::ALL.contains(&row.key), "{}", row.key.keys);
            let place = match row.when {
                When::Arranging => Where::Arranging,
                When::Editing => Where::Editing,
                When::OnText => Where::OnText,
                When::Always | When::Watching | When::Going => Where::Player,
            };
            assert_eq!(row.key.place, place, "{}", row.key.keys);
        }
        // Nobody else reads keys there.
        let sources = [
            include_str!("mod.rs"),
            include_str!("stage.rs"),
            include_str!("tracks.rs"),
            include_str!("transport.rs"),
            include_str!("actions.rs"),
            include_str!("editing.rs"),
            include_str!("exporting.rs"),
            include_str!("saving.rs"),
            include_str!("effects.rs"),
            include_str!("effects_panel.rs"),
            include_str!("texts.rs"),
            include_str!("text_panel.rs"),
        ];
        for source in sources {
            assert!(!source.contains("keystroke.key"));
        }
    }

    #[test]
    fn keys_are_read_as_they_are_pressed() {
        let press = |key: &'static str, is_arranging| {
            let now = match is_arranging {
                true => When::Arranging,
                false => When::Watching,
            };
            pressed(&Keystroke::parse(key).unwrap(), now)
        };
        let edit = |key: &'static str| pressed(&Keystroke::parse(key).unwrap(), When::Editing);
        assert_eq!(edit("i"), Some(Press::SetStart));
        assert_eq!(edit("space"), Some(Press::Play));
        assert_eq!(edit("m"), Some(Press::Mute));
        let on_text = |key: &'static str| pressed(&Keystroke::parse(key).unwrap(), When::OnText);
        assert_eq!(edit("left"), Some(Press::Skip(-5)));
        assert_eq!(on_text("left"), Some(Press::MoveText(-1.0, 0.0)));
        assert_eq!(on_text("t"), Some(Press::AddText));
        assert_eq!(on_text("m"), Some(Press::Mute));
        assert_eq!(edit("delete"), None);
        assert_eq!(press("i", false), None);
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
