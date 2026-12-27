//! What raw input means. Without calls of Windows, so that it is tested on every system.

use crate::vault::Code;
use deck_core::injected::MARKER;
use deck_core::keys::Key;

/// The flags of `RAWKEYBOARD`.
const BREAK: u16 = 1;
const E0: u16 = 2;
const E1: u16 = 4;
/// A key that another one is made of, such as the Shift that some keyboards add to the arrows.
const VK_NONE: u16 = 0xff;
const VK_PAUSE: u16 = 0x13;
const VK_NUMLOCK: u16 = 0x90;
/// A character that a program inserts without a key.
const VK_PACKET: u16 = 0xe7;
/// The Ctrl that Windows makes up when AltGr is pressed.
const ALTGR_CTRL: u16 = 0x21d;

/// The fields of `RAWKEYBOARD`, and whether the event is from a device.
#[derive(Clone, Copy)]
pub(super) struct RawKey {
    pub(super) make: u16,
    pub(super) flags: u16,
    pub(super) vk: u16,
    pub(super) extra: u32,
    pub(super) has_device: bool,
}

/// What it is. Without `Debug`, as it can tell a key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    /// Nothing, or a key of the deck.
    Nothing,
    Key {
        code: Code,
        down: bool,
    },
    /// Another program typed something.
    Foreign,
}

pub(super) fn key(raw: RawKey) -> Meaning {
    if raw.extra as usize == MARKER || raw.vk == VK_NONE || raw.make == ALTGR_CTRL {
        return Meaning::Nothing;
    }
    let is_extended = raw.flags & E0 != 0;
    let key = match raw.vk {
        VK_PACKET => return Meaning::Foreign,
        // Their codes on the wire are not those of the rest of Windows.
        VK_PAUSE => Some(Key::Pause),
        VK_NUMLOCK => Some(Key::NumLock),
        _ if raw.flags & E1 != 0 => None,
        // Media keys of some keyboards have no scan code.
        vk if raw.make == 0 => Key::from_windows_vk_extended(vk, is_extended),
        _ => Key::from_windows_scancode(raw.make, is_extended),
    };
    if !raw.has_device {
        // `SendInput` of another program. Its releases matter as little as its presses.
        return Meaning::Foreign;
    }
    // Nobody knows what an unknown key does, so it counts as another program.
    key.map_or(Meaning::Foreign, |key| Meaning::Key {
        code: key.into(),
        down: raw.flags & BREAK == 0,
    })
}

/// The mouse buttons that went down, by their numbers, from `usButtonFlags`.
pub(super) fn buttons(flags: u16, extra: u32) -> impl Iterator<Item = u8> {
    let flags = if extra as usize == MARKER { 0 } else { flags };
    [(1, 1), (4, 2), (16, 3), (64, 4), (256, 5)]
        .into_iter()
        .filter_map(move |(flag, number)| (flags & flag != 0).then_some(number))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(make: u16, flags: u16, vk: u16) -> RawKey {
        RawKey {
            make,
            flags,
            vk,
            extra: 0,
            has_device: true,
        }
    }

    fn is(meaning: Meaning, key: Key, down: bool) -> bool {
        let code = key.into();
        meaning == Meaning::Key { code, down }
    }

    #[test]
    fn keys_are_told_by_their_place() {
        // On an AZERTY keyboard the first key of the row is an A for Windows.
        assert!(is(key(raw(0x10, 0, 0x41)), Key::Q, true));
        assert!(is(key(raw(0x10, BREAK, 0x41)), Key::Q, false));
        assert!(is(key(raw(0x1d, E0, 0x11)), Key::ControlRight, true));
        assert!(is(key(raw(0x36, 0, 0x10)), Key::ShiftRight, true));
        assert!(is(key(raw(0x1c, E0, 0x0d)), Key::NumpadEnter, true));
        // On the wire these two have codes of others.
        assert!(is(key(raw(0x1d, E1, VK_PAUSE)), Key::Pause, true));
        assert!(is(key(raw(0x45, 0, VK_NUMLOCK)), Key::NumLock, true));
        assert!(is(key(raw(0, 0, 0xb3)), Key::MediaPlayPause, true));
    }

    #[test]
    fn what_no_finger_pressed_is_left_out() {
        assert!(key(raw(0x2a, E0, VK_NONE)) == Meaning::Nothing);
        assert!(key(raw(ALTGR_CTRL, 0, 0x11)) == Meaning::Nothing);
        let mut ours = raw(0x10, 0, 0x51);
        ours.extra = MARKER as u32;
        ours.has_device = false;
        assert!(key(ours) == Meaning::Nothing);
        ours.extra = 0;
        assert!(key(ours) == Meaning::Foreign, "of another program");
        assert!(key(raw(0, 0, VK_PACKET)) == Meaning::Foreign);
        assert!(key(raw(0x70, 0, 0)) == Meaning::Foreign, "unknown");
    }

    #[test]
    fn buttons_count_when_they_go_down() {
        let of = |flags| buttons(flags, 0).collect::<Vec<_>>();
        assert_eq!(of(1 | 4), [1, 2]);
        assert_eq!(of(16 | 64 | 256), [3, 4, 5]);
        // Released, or the wheel.
        assert!(of(2 | 8 | 32 | 128 | 512 | 1024).is_empty());
        assert_eq!(buttons(1, MARKER as u32).count(), 0);
    }
}
