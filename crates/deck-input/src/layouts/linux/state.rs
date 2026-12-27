//! Follows the keys of a keyboard, for a reader that gets them without the desktop.

use super::keymap::{Modifiers, char_of, keycode, mod_bit};
use crate::error::Result;
use deck_core::keys::Key;
use deck_layout::Level;
use xkbcommon::xkb::{self, KeyDirection};

/// Works out what a key gives from the keys before it, with the desktop's own keymap. Options of the
/// layout, such as Caps Lock as another Ctrl, count as they do in every window.
///
/// The layouts have the numbers of the [`LayoutBackend`](crate::LayoutBackend). Make a new one after
/// [`ListChanged`](crate::LayoutEvent::ListChanged).
///
/// It cannot be sent to another thread: open it on the one that reads the keys. It keeps no key but the
/// modifiers that are down, and prints none.
pub struct KeyState {
    keymap: xkb::Keymap,
    state: xkb::State,
    modifiers: Modifiers,
    /// The number in the keymap for each layout; `None` for an input method.
    groups: Vec<Option<u32>>,
}

/// How a key was pressed. It has no `Debug`, as it can tell the key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Press {
    /// Whether Shift and AltGr were down. Without Caps Lock, which is for
    /// [`Table::level`](deck_layout::Table::level).
    pub level: Level,
    /// Whether Caps Lock was on.
    pub caps_lock: bool,
    /// Whether Ctrl, Alt or Meta was down, so that the key is a command.
    pub is_command: bool,
    /// Whether a modifier or a layout was in effect for this key only, as with sticky keys.
    pub is_latched: bool,
    /// The character that it gives. `None` for a dead key, for a key that types nothing, and for one
    /// that gives several. If it is not the one that the layout's table has for this level, something
    /// is on that the table does not know.
    pub character: Option<char>,
}

impl KeyState {
    /// Follows the keyboard of this session, with nothing held, Caps Lock off and the first layout. Call
    /// [`resume`](Self::resume) next.
    ///
    /// # Errors
    ///
    /// Where [`layouts::open`](crate::layouts::open) fails, and where more layouts are set up than one
    /// keymap holds.
    pub fn open() -> Result<Self> {
        let (keymap, groups) = super::keymap_of_session()?;
        Ok(Self::new(keymap, groups))
    }

    pub(super) fn new(keymap: xkb::Keymap, groups: Vec<Option<u32>>) -> Self {
        Self {
            state: xkb::State::new(&keymap),
            modifiers: Modifiers::new(&keymap),
            keymap,
            groups,
        }
    }

    /// Starts anew from what is known now: which keys are down, whether Caps Lock is on, and which layout
    /// is active. Returns whether that layout has keys at all: an input method has none.
    pub fn resume(&mut self, held: &[Key], caps_lock: bool, layout: usize) -> bool {
        self.state = xkb::State::new(&self.keymap);
        for key in held {
            self.state.update_key(keycode(*key), KeyDirection::Down);
        }
        // A held key may have latched or locked something when it went down. That is long over.
        let locked = if caps_lock {
            mod_bit(self.modifiers.caps_lock)
        } else {
            0
        };
        let group = self.group(layout);
        self.update(0, locked, 0, group.unwrap_or(0));
        group.is_some()
    }

    /// The desktop has switched to another layout. Returns the same as [`resume`](Self::resume).
    pub fn set_layout(&mut self, layout: usize) -> bool {
        let group = self.group(layout);
        let mods = |part| self.state.serialize_mods(part);
        let (latched, locked) = (mods(xkb::STATE_MODS_LATCHED), mods(xkb::STATE_MODS_LOCKED));
        let latched_group = self.state.serialize_layout(xkb::STATE_LAYOUT_LATCHED);
        self.update(latched, locked, latched_group, group.unwrap_or(0));
        group.is_some()
    }

    /// A key went down. Not for its repetitions.
    pub fn press(&mut self, key: Key) -> Press {
        let code = keycode(key);
        // Asked before the key counts, as in a window: Shift does not act on itself.
        let is_active = |index| {
            self.state
                .mod_index_is_active(index, xkb::STATE_MODS_EFFECTIVE)
        };
        let press = Press {
            level: Level::new(
                is_active(self.modifiers.shift),
                is_active(self.modifiers.alt_gr),
            ),
            caps_lock: is_active(self.modifiers.caps_lock),
            is_command: self.modifiers.command.into_iter().any(is_active),
            is_latched: self.state.serialize_mods(xkb::STATE_MODS_LATCHED) != 0
                || self.state.serialize_layout(xkb::STATE_LAYOUT_LATCHED) != 0,
            character: char_of(self.state.key_get_one_sym(code)),
        };
        self.state.update_key(code, KeyDirection::Down);
        press
    }

    /// A key went up.
    pub fn release(&mut self, key: Key) {
        self.state.update_key(keycode(key), KeyDirection::Up);
    }

    /// Whether Caps Lock is on now.
    pub fn caps_lock(&self) -> bool {
        let index = self.modifiers.caps_lock;
        self.state
            .mod_index_is_active(index, xkb::STATE_MODS_LOCKED)
    }

    fn group(&self, layout: usize) -> Option<u32> {
        self.groups.get(layout).copied().flatten()
    }

    /// Sets everything but what is held.
    fn update(&mut self, latched: u32, locked: u32, latched_group: u32, group: u32) {
        let held = self.state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
        let held_group = self.state.serialize_layout(xkb::STATE_LAYOUT_DEPRESSED);
        self.state
            .update_mask(held, latched, locked, held_group, latched_group, group);
    }
}

#[cfg(test)]
mod tests {
    use super::super::keymap;
    use super::*;
    use deck_layout::testing;

    /// us, an input method, ru, nl.
    fn state() -> KeyState {
        let keymap = keymap::parse(keymap::SAVED.into()).unwrap();
        KeyState::new(keymap, vec![Some(0), None, Some(1), Some(2)])
    }

    fn tap(state: &mut KeyState, key: Key) -> Press {
        let press = state.press(key);
        state.release(key);
        press
    }

    fn typed(state: &mut KeyState, key: Key) -> Option<char> {
        tap(state, key).character
    }

    #[test]
    fn shift_and_caps_lock_are_told_apart() {
        let mut state = state();
        assert_eq!(typed(&mut state, Key::Q), Some('q'));
        assert!(state.press(Key::ShiftLeft).level == Level::Plain);
        let press = tap(&mut state, Key::Q);
        assert!(press.level == Level::Shift && press.character == Some('Q'));
        state.release(Key::ShiftLeft);
        tap(&mut state, Key::CapsLock);
        assert!(state.caps_lock());
        let press = tap(&mut state, Key::Q);
        assert!(press.level == Level::Plain && press.caps_lock);
        assert!(press.character == Some('Q'));
        let us = testing::us();
        let level = us.table().unwrap().level(Key::Q, false, false, true);
        assert_eq!(level, Level::Shift, "the table says the same");
        tap(&mut state, Key::CapsLock);
        assert!(!state.caps_lock());
        assert_eq!(typed(&mut state, Key::Q), Some('q'));
    }

    #[test]
    fn a_new_layout_leaves_the_modifiers_alone() {
        let mut state = state();
        tap(&mut state, Key::CapsLock);
        state.press(Key::ShiftLeft);
        assert!(state.set_layout(2));
        // Shift takes back what Caps Lock does.
        assert_eq!(typed(&mut state, Key::Q), Some('й'));
        state.release(Key::ShiftLeft);
        assert_eq!(typed(&mut state, Key::Q), Some('Й'));
        assert!(state.set_layout(3) && state.set_layout(0));
        assert_eq!(typed(&mut state, Key::Digit1), Some('1'));
        assert!(!state.set_layout(1), "an input method has no keys");
        assert!(!state.set_layout(9));
    }

    #[test]
    fn commands_and_dead_keys_are_marked() {
        let mut state = state();
        assert!(!tap(&mut state, Key::V).is_command);
        for modifier in [Key::ControlLeft, Key::AltLeft, Key::MetaLeft] {
            state.press(modifier);
            assert!(tap(&mut state, Key::V).is_command);
            state.release(modifier);
        }
        assert!(!tap(&mut state, Key::V).is_command);
        state.set_layout(3);
        assert_eq!(typed(&mut state, Key::Quote), None, "a dead key");
        assert_eq!(typed(&mut state, Key::Backspace), None);
        assert_eq!(typed(&mut state, Key::F1), None);
        state.press(Key::AltRight);
        let press = tap(&mut state, Key::E);
        assert!(press.level == Level::AltGr && press.character == Some('€'));
        assert!(!press.is_command && !press.is_latched);
    }

    #[test]
    fn reading_goes_on_with_what_is_held() {
        let mut state = state();
        tap(&mut state, Key::CapsLock);
        assert!(state.resume(&[Key::ShiftRight, Key::A], false, 2));
        assert_eq!(typed(&mut state, Key::Q), Some('Й'));
        state.release(Key::ShiftRight);
        assert_eq!(typed(&mut state, Key::Q), Some('й'));
        assert!(state.resume(&[], true, 0));
        assert_eq!(typed(&mut state, Key::Q), Some('Q'));
        assert!(!state.resume(&[], false, 1));
        // Caps Lock that is down while the reading starts is not a new press.
        assert!(state.resume(&[Key::CapsLock], true, 0) && state.caps_lock());
        assert!(state.resume(&[Key::CapsLock], false, 0) && !state.caps_lock());
    }
}
