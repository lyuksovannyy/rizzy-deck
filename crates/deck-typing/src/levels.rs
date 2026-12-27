//! What a key gives, worked out from the keys before it.

use crate::source::Held;
use deck_core::keys::{Key, Modifiers};
use deck_layout::{Layout, Level, Table};
use std::sync::Arc;

/// How a key was pressed. It has no `Debug`, as it can tell the key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Press {
    /// What Shift and AltGr give, without Caps Lock.
    pub(crate) level: Level,
    pub(crate) caps_lock: bool,
    /// Whether Ctrl, Alt or Meta was down, so that the key is a command.
    pub(crate) is_command: bool,
    /// Whether a modifier was in effect for this key only.
    pub(crate) is_latched: bool,
    /// The one character that it gives.
    pub(crate) character: Option<char>,
}

/// Follows the modifiers. It stays on the thread of the worker.
pub(crate) trait Levels {
    /// Starts anew. Returns whether the layout has keys at all: an input method has none.
    fn resume(&mut self, held: &Held, caps_lock: bool, layout: usize) -> bool;
    /// The desktop has switched to another layout. Returns the same.
    fn set_layout(&mut self, layout: usize) -> bool;
    fn set_caps_lock(&mut self, on: bool);
    /// A key went down, not for its repetitions.
    fn press(&mut self, key: Key) -> Press;
    fn release(&mut self, key: Key);
    fn caps_lock(&self) -> bool;
}

/// From the tables of the layouts, where the system tells no more: Windows, macOS and tests.
pub(crate) struct TableLevels {
    layouts: Arc<[Layout]>,
    active: usize,
    held: Vec<Key>,
    caps_lock: bool,
    alt_gr: AltGr,
}

/// Which keys are AltGr.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum AltGr {
    /// The right Alt key, if the layout has something for it.
    Right,
    /// Both, as the Option keys of macOS.
    Both,
}

impl TableLevels {
    pub(crate) fn new(layouts: Arc<[Layout]>, alt_gr: AltGr) -> Self {
        Self {
            layouts,
            active: 0,
            held: Vec::new(),
            caps_lock: false,
            alt_gr,
        }
    }

    fn table(&self) -> Option<&Table> {
        self.layouts.get(self.active)?.table()
    }

    fn has_alt_gr(&self) -> bool {
        let table = self.table();
        table.is_some_and(|table| table.iter().any(|(_, level, _)| level.alt_gr()))
    }
}

impl Levels for TableLevels {
    fn resume(&mut self, held: &Held, caps_lock: bool, layout: usize) -> bool {
        self.held.clone_from(&held.modifiers);
        self.caps_lock = caps_lock;
        self.set_layout(layout)
    }

    fn set_layout(&mut self, layout: usize) -> bool {
        self.active = layout;
        self.table().is_some()
    }

    fn set_caps_lock(&mut self, on: bool) {
        self.caps_lock = on;
    }

    fn press(&mut self, key: Key) -> Press {
        let held: Modifiers = self.held.iter().copied().collect();
        let alt_gr = match self.alt_gr {
            AltGr::Right => self.held.contains(&Key::AltRight) && self.has_alt_gr(),
            AltGr::Both => held.alt(),
        };
        let is_alt = held.alt() && !alt_gr;
        // Windows presses the left Ctrl together with AltGr.
        let is_alt_gr = alt_gr && self.alt_gr == AltGr::Right;
        let is_ctrl = held.ctrl() && !(is_alt_gr && !self.held.contains(&Key::ControlRight));
        let level = Level::new(held.shift(), alt_gr);
        let character = self.table().and_then(|table| {
            let level = table.level(key, held.shift(), alt_gr, self.caps_lock);
            table.get(key, level)?.as_char()
        });
        let press = Press {
            level,
            caps_lock: self.caps_lock,
            is_command: is_ctrl || held.meta() || is_alt,
            is_latched: false,
            character,
        };
        if key == Key::CapsLock {
            self.caps_lock = !self.caps_lock;
        }
        if key.as_modifier().is_some() && !self.held.contains(&key) {
            self.held.push(key);
        }
        press
    }

    fn release(&mut self, key: Key) {
        self.held.retain(|held| *held != key);
    }

    fn caps_lock(&self) -> bool {
        self.caps_lock
    }
}

/// From the keymap of the desktop.
#[cfg(target_os = "linux")]
impl Levels for deck_input::layouts::linux::KeyState {
    fn resume(&mut self, held: &Held, caps_lock: bool, layout: usize) -> bool {
        Self::resume(self, &held.modifiers, caps_lock, layout)
    }

    fn set_layout(&mut self, layout: usize) -> bool {
        Self::set_layout(self, layout)
    }

    /// It follows the key itself, with the options of the layout.
    fn set_caps_lock(&mut self, _on: bool) {}

    fn press(&mut self, key: Key) -> Press {
        let press = Self::press(self, key);
        Press {
            level: press.level,
            caps_lock: press.caps_lock,
            is_command: press.is_command,
            is_latched: press.is_latched,
            character: press.character,
        }
    }

    fn release(&mut self, key: Key) {
        Self::release(self, key);
    }

    fn caps_lock(&self) -> bool {
        Self::caps_lock(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing::{input_method, nl, ru, us};

    fn typed(levels: &mut TableLevels, key: Key) -> Option<char> {
        let press = levels.press(key);
        levels.release(key);
        press.character
    }

    #[test]
    fn tables_give_what_a_window_gets() {
        let layouts: Arc<[Layout]> = [us(), ru(), nl(), input_method()].into();
        let mut levels = TableLevels::new(layouts, AltGr::Right);
        let held = Held {
            modifiers: vec![Key::ShiftRight],
            ..Held::default()
        };
        assert!(levels.resume(&held, false, 0));
        assert!(typed(&mut levels, Key::Q) == Some('Q'));
        levels.release(Key::ShiftRight);
        assert!(typed(&mut levels, Key::Q) == Some('q'));
        typed(&mut levels, Key::CapsLock);
        assert!(levels.caps_lock());
        let press = levels.press(Key::Q);
        assert!(press.character == Some('Q') && press.level == Level::Plain && press.caps_lock);
        assert!(typed(&mut levels, Key::Digit1) == Some('1'));
        levels.set_caps_lock(false);
        assert!(levels.set_layout(1));
        assert!(typed(&mut levels, Key::Q) == Some('й'));

        assert!(levels.set_layout(2));
        assert!(typed(&mut levels, Key::Quote).is_none(), "a dead key");
        assert!(typed(&mut levels, Key::Numpad1).is_none());
        levels.press(Key::AltRight);
        let press = levels.press(Key::E);
        assert!(press.character == Some('€') && !press.is_command);
        levels.press(Key::ControlLeft);
        assert!(!levels.press(Key::E).is_command, "as Windows does it");
        levels.release(Key::ControlLeft);
        levels.release(Key::AltRight);
        assert!(!levels.set_layout(3), "an input method");
    }

    #[test]
    fn commands_are_told_from_characters() {
        let layouts: Arc<[Layout]> = [nl()].into();
        for (alt_gr, option_types) in [(AltGr::Right, false), (AltGr::Both, true)] {
            let mut levels = TableLevels::new(layouts.clone(), alt_gr);
            levels.resume(&Held::default(), false, 0);
            for key in [Key::ControlLeft, Key::MetaRight] {
                levels.press(key);
                assert!(levels.press(Key::V).is_command);
                levels.release(key);
            }
            levels.press(Key::AltLeft);
            assert!(levels.press(Key::V).is_command != option_types);
        }
    }
}
