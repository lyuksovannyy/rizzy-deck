//! What the [built-in keys](crate::builtin_keys) of the viewer do, in one table. The tooltips and the menu take
//! theirs from it.

use super::menu::{Act, Goal};
use crate::builtin_keys::{self as all, BuiltinKey};
use gpui_kit::{App, Keystroke};

/// When a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// Whatever is shown.
    Always,
    /// While something stands still.
    Still,
    /// While something moves.
    Animation,
}

/// All keys of the viewer. The first one for something is the one that is shown.
#[rustfmt::skip]
pub const KEYS: &[(&BuiltinKey, When, Act)] = &[
    (&all::NEXT_FILE, When::Always, Act::Go(Goal::Next)),
    (&all::PREVIOUS_FILE, When::Always, Act::Go(Goal::Previous)),
    (&all::RIGHT_IN_VIEWER, When::Always, Act::Sideways(1)),
    (&all::LEFT_IN_VIEWER, When::Always, Act::Sideways(-1)),
    (&all::DOWN_IN_VIEWER, When::Always, Act::Up(-1)),
    (&all::UP_IN_VIEWER, When::Always, Act::Up(1)),
    (&all::NEXT_FILE_TOO, When::Still, Act::Go(Goal::Next)),
    (&all::PLAY_ANIMATION, When::Animation, Act::Play),
    (&all::FIRST_FILE, When::Always, Act::Go(Goal::First)),
    (&all::LAST_FILE, When::Always, Act::Go(Goal::Last)),
    (&all::PREVIOUS_FRAME, When::Animation, Act::Frame(-1)),
    (&all::NEXT_FRAME, When::Animation, Act::Frame(1)),
    (&all::LOOP_ANIMATION, When::Animation, Act::Loop),
    (&all::ENLARGE_PICTURE, When::Always, Act::Zoom(true)),
    (&all::ENLARGE_PICTURE_TOO, When::Always, Act::Zoom(true)),
    (&all::SHRINK_PICTURE, When::Always, Act::Zoom(false)),
    (&all::FIT_PICTURE, When::Always, Act::Fit),
    (&all::FULL_SIZE, When::Always, Act::FullSize),
    (&all::TURN_LEFT, When::Always, Act::Turn(-1)),
    (&all::TURN_RIGHT, When::Always, Act::Turn(1)),
    (&all::FILL_SCREEN, When::Always, Act::FullScreen),
    (&all::FILL_SCREEN_TOO, When::Always, Act::FullScreen),
    (&all::COPY_PICTURE, When::Always, Act::Copy),
    (&all::COPY_FILE_PATH, When::Always, Act::CopyPath),
    (&all::OPEN_FILE, When::Always, Act::Open),
    (&all::SHOW_IN_FOLDER, When::Always, Act::ShowInFolder),
    (&all::CLOSE_VIEWER, When::Always, Act::Close),
    (&all::LEAVE_VIEWER, When::Always, Act::Back),
];

/// What was pressed, with exactly these modifiers.
pub fn pressed(keystroke: &Keystroke, moves: bool) -> Option<Act> {
    let works = |when: When| match when {
        When::Always => true,
        When::Still => !moves,
        When::Animation => moves,
    };
    let mut keys = KEYS.iter().filter(|(_, when, _)| works(*when));
    let (.., act) = keys.find(|(key, ..)| key.pressed(keystroke))?;
    Some(*act)
}

/// The first key that does this.
pub fn key_of(act: Act) -> Option<&'static BuiltinKey> {
    let (key, ..) = KEYS.iter().find(|(.., other)| *other == act)?;
    Some(key)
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
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_key_does_one_thing() {
        for (index, (key, when, _)) in KEYS.iter().enumerate() {
            let clash = KEYS[index + 1..].iter().find(|(other, at, _)| {
                let together = when == at || *when == When::Always || *at == When::Always;
                together && other.shortcut() == key.shortcut()
            });
            assert!(clash.is_none(), "{}", key.keys);
        }
    }

    #[test]
    fn the_viewer_has_the_keys_of_the_list_and_no_others() {
        for key in all::ALL.iter().filter(|key| key.place == Where::Viewer) {
            assert!(KEYS.iter().any(|(own, ..)| own == key), "{}", key.keys);
        }
        assert!(KEYS.iter().all(|(key, ..)| key.place == Where::Viewer));
    }
}
