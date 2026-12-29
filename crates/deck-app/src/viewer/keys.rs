//! What the [built-in keys](crate::builtin_keys) of the viewer do, in one table. The tooltips and the menu take
//! theirs from it.

use super::edit::EditAct;
use super::edit::save::SaveAct;
use super::edit::tools::{MarkAct, Tool, act_of};
use super::menu::{Act, Goal};
use crate::builtin_keys::{self as all, BuiltinKey};
use gpui_kit::{App, Keystroke};

/// When a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Whatever is shown.
    Always,
    /// The same, but not while it is edited: it is about the file, or about others.
    Viewing,
    /// While a picture is looked at, whether or not it moves.
    Looking,
    /// While a picture is edited.
    Editing,
    /// While a video or a sound is edited. All its other keys are those of the player.
    EditingClip,
    /// While something stands still.
    Still,
    /// While something is looked at or played that can be edited.
    Standing,
    /// While a picture is shown, whether or not it moves, or is edited.
    Picture,
    /// While a picture moves.
    Animation,
    /// While a video or a sound is played. All its other keys are [those of the player](crate::pages::media::press_for_file).
    Clip,
    /// While something moves or is heard.
    Moving,
}

impl When {
    /// Whether keys of this kind work now, which is `Still`, `Animation`, `Clip`, `Editing` or `EditingClip`.
    fn is_on(self, now: Self) -> bool {
        match self {
            Self::Always => true,
            Self::Viewing => !matches!(now, Self::Editing | Self::EditingClip),
            Self::Looking => matches!(now, Self::Still | Self::Animation),
            Self::Picture => !matches!(now, Self::Clip | Self::EditingClip),
            Self::Standing => matches!(now, Self::Still | Self::Clip),
            Self::Moving => matches!(now, Self::Animation | Self::Clip | Self::EditingClip),
            Self::Still | Self::Animation | Self::Clip | Self::Editing | Self::EditingClip => {
                self == now
            }
        }
    }
}

/// All keys of the viewer. The first one for something is the one that is shown.
#[rustfmt::skip]
pub const KEYS: &[(&BuiltinKey, When, Act)] = &[
    (&all::NEXT_FILE, When::Viewing, Act::Go(Goal::Next)),
    (&all::PREVIOUS_FILE, When::Viewing, Act::Go(Goal::Previous)),
    (&all::RIGHT_IN_VIEWER, When::Picture, Act::Sideways(1)),
    (&all::LEFT_IN_VIEWER, When::Picture, Act::Sideways(-1)),
    (&all::DOWN_IN_VIEWER, When::Picture, Act::Up(-1)),
    (&all::UP_IN_VIEWER, When::Picture, Act::Up(1)),
    (&all::NEXT_FILE_TOO, When::Still, Act::Go(Goal::Next)),
    (&all::PLAY_ANIMATION, When::Animation, Act::Play),
    (&all::FIRST_FILE, When::Looking, Act::Go(Goal::First)),
    (&all::LAST_FILE, When::Looking, Act::Go(Goal::Last)),
    (&all::PREVIOUS_FRAME, When::Animation, Act::Frame(-1)),
    (&all::NEXT_FRAME, When::Animation, Act::Frame(1)),
    (&all::LOOP_ANIMATION, When::Moving, Act::Loop),
    (&all::ENLARGE_PICTURE, When::Picture, Act::Zoom(true)),
    (&all::ENLARGE_PICTURE_TOO, When::Picture, Act::Zoom(true)),
    (&all::SHRINK_PICTURE, When::Picture, Act::Zoom(false)),
    (&all::FIT_PICTURE, When::Picture, Act::Fit),
    (&all::FULL_SIZE, When::Picture, Act::FullSize),
    (&all::TURN_LEFT, When::Always, Act::Turn(-1)),
    (&all::TURN_RIGHT, When::Always, Act::Turn(1)),
    (&all::FILL_SCREEN, When::Always, Act::FullScreen),
    (&all::FILL_SCREEN_TOO, When::Always, Act::FullScreen),
    (&all::COPY_PICTURE, When::Always, Act::Copy),
    (&all::COPY_FILE_PATH, When::Always, Act::CopyPath),
    (&all::OPEN_FILE, When::Always, Act::Open),
    (&all::SHOW_IN_FOLDER, When::Always, Act::ShowInFolder),
    (&all::RENAME_SHOWN, When::Viewing, Act::Rename),
    (&all::DELETE_SHOWN, When::Viewing, Act::Delete),
    (&all::UNDO_SHOWN, When::Viewing, Act::Undo),
    (&all::CLOSE_VIEWER, When::Always, Act::Close),
    (&all::LEAVE_VIEWER, When::Always, Act::Back),
    (&all::EDIT_PICTURE, When::Standing, Act::Edit),
    (&all::CROP_CLIP, When::EditingClip, Act::Editor(EditAct::Crop)),
    (&all::CROP_PICTURE, When::Editing, Act::Editor(EditAct::Crop)),
    (&all::APPLY_CROP, When::Editing, Act::Editor(EditAct::Apply)),
    (&all::SELECT_MARK, When::Editing, act_of(Tool::Select)),
    (&all::DRAW_ARROW, When::Editing, act_of(Tool::Arrow)),
    (&all::DRAW_TEXT, When::Editing, act_of(Tool::Text)),
    (&all::DRAW_RECTANGLE, When::Editing, act_of(Tool::Rectangle)),
    (&all::DRAW_ELLIPSE, When::Editing, act_of(Tool::Ellipse)),
    (&all::DRAW_LINE, When::Editing, act_of(Tool::Line)),
    (&all::DRAW_WITH_PEN, When::Editing, act_of(Tool::Pen)),
    (&all::COVER_PART, When::Editing, act_of(Tool::Cover)),
    (&all::DUPLICATE_MARK, When::Editing, Act::Editor(EditAct::Mark(MarkAct::Duplicate))),
    (&all::DELETE_MARK, When::Editing, Act::Editor(EditAct::Mark(MarkAct::Delete))),
    (&all::DELETE_MARK_TOO, When::Editing, Act::Editor(EditAct::Mark(MarkAct::Delete))),
    (&all::SAVE_PICTURE, When::Editing, Act::Editor(EditAct::Save(SaveAct::Version))),
    (&all::SAVE_PICTURE_AS, When::Editing, Act::Editor(EditAct::Save(SaveAct::Elsewhere))),
    (&all::UNDO_PICTURE, When::Editing, Act::Editor(EditAct::Undo)),
    (&all::REDO_PICTURE, When::Editing, Act::Editor(EditAct::Redo)),
    (&all::REDO_PICTURE_TOO, When::Editing, Act::Editor(EditAct::Redo)),
];

/// What was pressed, with exactly these modifiers.
pub fn pressed(keystroke: &Keystroke, now: When) -> Option<Act> {
    let mut keys = KEYS.iter().filter(|(_, when, _)| when.is_on(now));
    let (.., act) = keys.find(|(key, ..)| key.pressed(keystroke))?;
    Some(*act)
}

/// The first key that does this.
pub fn key_of(act: Act) -> Option<&'static BuiltinKey> {
    let (key, ..) = KEYS.iter().find(|(.., other)| *other == act)?;
    Some(key)
}

/// What the first key that does this is said to do, for a button and a menu that have the same.
pub fn title_of(act: Act) -> &'static str {
    key_of(act).map_or("", |key| key.title)
}

/// The tooltip of the button for beginning anew, which the player has.
pub fn loop_hint(cx: &App) -> String {
    hint("Loop", Act::Loop, cx)
}

/// A title with the key that does the same, for a tooltip: "Fit (0)".
pub fn hint(title: &str, act: Act, cx: &App) -> String {
    match key_of(act).and_then(|key| key.hint(cx)) {
        Some(keys) => format!("{title} ({keys})"),
        None => title.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_keys::Where;
    use crate::pages::media::press_for_file;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_key_does_one_thing() {
        for (index, (key, when, _)) in KEYS.iter().enumerate() {
            let clash = KEYS[index + 1..].iter().find(|(other, at, _)| {
                let mut all = [
                    When::Still,
                    When::Animation,
                    When::Clip,
                    When::Editing,
                    When::EditingClip,
                ]
                .into_iter();
                let together = all.any(|now| when.is_on(now) && at.is_on(now));
                together && other.shortcut() == key.shortcut()
            });
            assert!(clash.is_none(), "{}", key.keys);
        }
    }

    #[test]
    fn a_video_has_the_keys_of_the_player_and_none_twice() {
        let mut shared = Vec::new();
        for (key, when, _) in KEYS.iter().filter(|(_, when, _)| when.is_on(When::Clip)) {
            let strokes = [
                ("Space", "space"),
                ("Left", "left"),
                ("Right", "right"),
                ("Home", "home"),
                ("End", "end"),
                ("Comma", ","),
                ("Period", "."),
                ("M", "m"),
            ];
            let stroke = strokes.iter().find(|(keys, _)| *keys == key.keys);
            if stroke.is_some_and(|(_, stroke)| {
                press_for_file(&Keystroke::parse(stroke).unwrap()).is_some()
            }) {
                shared.push((key.keys, when));
            }
        }
        assert_eq!(shared, []);
        // Those for a size and for the others in the folder with the arrows are only for pictures.
        for key in ["=", "0", "1", "up", "right"] {
            assert_eq!(pressed(&Keystroke::parse(key).unwrap(), When::Clip), None);
        }
        let next = pressed(&Keystroke::parse("pagedown").unwrap(), When::Clip);
        assert_eq!(next, Some(Act::Go(Goal::Next)));
    }

    #[test]
    fn the_viewer_has_the_keys_of_the_list_and_no_others() {
        let editors = [Where::PictureEditor, Where::ClipEditor];
        let is_ours = |key: &BuiltinKey| key.place == Where::Viewer || editors.contains(&key.place);
        for key in all::ALL.iter().filter(|key| is_ours(key)) {
            assert!(KEYS.iter().any(|(own, ..)| own == key), "{}", key.keys);
        }
        for (key, when, _) in KEYS {
            assert!(is_ours(key));
            let place = match when {
                When::Editing => Where::PictureEditor,
                When::EditingClip => Where::ClipEditor,
                _ => Where::Viewer,
            };
            assert_eq!(key.place, place, "{}", key.keys);
        }
    }

    #[test]
    fn nothing_is_done_to_a_file_while_it_is_edited() {
        let editing = |key: &'static str| pressed(&Keystroke::parse(key).unwrap(), When::Editing);
        // It is about the mark that is chosen, and about nothing if there is none.
        let delete = Act::Editor(EditAct::Mark(MarkAct::Delete));
        assert_eq!(editing("delete"), Some(delete));
        for key in ["f2", "pagedown", "pageup", "home", "end", "space"] {
            assert_eq!(editing(key), None, "{key}");
        }
        let undo = editing(crate::mod_key!("z"));
        assert_eq!(undo, Some(Act::Editor(EditAct::Undo)));
    }
}
