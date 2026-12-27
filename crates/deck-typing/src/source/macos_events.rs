//! What the events of macOS mean. Without calls of macOS, so that it is tested on every system.

use super::Input;
use deck_core::injected::MARKER;
use deck_core::keys::Key;

pub(super) const LEFT_DOWN: u32 = 1;
pub(super) const RIGHT_DOWN: u32 = 3;
pub(super) const KEY_DOWN: u32 = 10;
pub(super) const KEY_UP: u32 = 11;
pub(super) const FLAGS_CHANGED: u32 = 12;
pub(super) const OTHER_DOWN: u32 = 25;

/// Everything that the tap asks for.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) const KINDS: [u32; 6] = [
    LEFT_DOWN,
    RIGHT_DOWN,
    KEY_DOWN,
    KEY_UP,
    FLAGS_CHANGED,
    OTHER_DOWN,
];

pub(super) const CAPS_LOCK: u64 = 0x1_0000;

/// The bits of the flags that tell the left key from the right one.
const SIDES: [(Key, u64); 8] = [
    (Key::ControlLeft, 0x1),
    (Key::ShiftLeft, 0x2),
    (Key::ShiftRight, 0x4),
    (Key::MetaLeft, 0x8),
    (Key::MetaRight, 0x10),
    (Key::AltLeft, 0x20),
    (Key::AltRight, 0x40),
    (Key::ControlRight, 0x2000),
];

/// The fields of an event.
#[derive(Clone, Copy)]
pub(super) struct RawEvent {
    pub(super) kind: u32,
    pub(super) key: u16,
    pub(super) flags: u64,
    pub(super) is_repeat: bool,
    /// Counted from 0.
    pub(super) button: u8,
    /// `kCGEventSourceUserData`.
    pub(super) mark: i64,
    /// The process that made it; 0 for a device.
    pub(super) pid: i64,
}

/// What it is; `None` for nothing, or a key of the deck. `own_pid` is this process.
pub(super) fn read(event: RawEvent, own_pid: i64) -> Option<Input> {
    if event.mark == MARKER as i64 || event.pid == own_pid {
        return None;
    }
    let foreign = event.pid != 0;
    let key = |down| {
        let Some(key) = Key::from_macos(event.key) else {
            // Nobody knows what it does.
            return Some(Input::Key {
                code: Key::Space.into(),
                down,
                repeat: false,
                foreign: true,
            });
        };
        Some(Input::Key {
            code: key.into(),
            down,
            repeat: down && event.is_repeat,
            foreign,
        })
    };
    match event.kind {
        LEFT_DOWN | RIGHT_DOWN => Some(Input::Click),
        OTHER_DOWN if event.button <= 2 => Some(Input::Click),
        OTHER_DOWN => Some(Input::Side(event.button + 1)),
        KEY_DOWN => key(true),
        KEY_UP => key(false),
        FLAGS_CHANGED if Key::from_macos(event.key) == Some(Key::CapsLock) => {
            Some(Input::CapsLock(event.flags & CAPS_LOCK != 0))
        }
        FLAGS_CHANGED => {
            // Others, such as Fn, change no text.
            let of_key = Key::from_macos(event.key)?;
            let (_, bit) = SIDES.into_iter().find(|(side, _)| *side == of_key)?;
            key(event.flags & bit != 0)
        }
        _ => None,
    }
}

/// The modifiers that are down.
pub(super) fn modifiers(flags: u64) -> Vec<Key> {
    let sides = SIDES.into_iter();
    sides
        .filter(|(_, bit)| flags & bit != 0)
        .map(|(key, _)| key)
        .collect()
}

/// How often the tap was started again after macOS had stopped it.
#[derive(Default)]
pub(super) struct Restarts(Vec<u64>);

impl Restarts {
    const MOST: usize = 3;
    const WITHIN: u64 = 60_000;

    /// Whether it may be started once more, at this time in milliseconds.
    pub(super) fn allow(&mut self, now: u64) -> bool {
        self.0.retain(|at| now.saturating_sub(*at) < Self::WITHIN);
        if self.0.len() == Self::MOST {
            return false;
        }
        self.0.push(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: i64 = 77;

    fn event(kind: u32, key: Key, flags: u64) -> RawEvent {
        RawEvent {
            kind,
            key: key.to_macos().unwrap(),
            flags,
            is_repeat: false,
            button: 0,
            mark: 0,
            pid: 0,
        }
    }

    fn is(event: RawEvent, expected: Option<Input>) -> bool {
        read(event, OURS) == expected
    }

    #[test]
    fn keys_and_modifiers_are_told() {
        let press = event(KEY_DOWN, Key::Q, 0);
        assert!(is(press, Some(Input::key(Key::Q, true))));
        assert!(is(
            event(KEY_UP, Key::Q, 0),
            Some(Input::key(Key::Q, false))
        ));
        let repeat = RawEvent {
            is_repeat: true,
            ..press
        };
        let repeated = read(repeat, OURS);
        assert!(matches!(repeated, Some(Input::Key { repeat: true, .. })));

        // The right Shift goes down while the left one is held, and up again.
        let shift = |flags| event(FLAGS_CHANGED, Key::ShiftRight, flags);
        assert!(is(shift(0x2_0006), Some(Input::key(Key::ShiftRight, true))));
        assert!(is(
            shift(0x2_0002),
            Some(Input::key(Key::ShiftRight, false))
        ));
        for on in [true, false] {
            let caps_lock = event(FLAGS_CHANGED, Key::CapsLock, if on { CAPS_LOCK } else { 0 });
            assert!(is(caps_lock, Some(Input::CapsLock(on))));
        }
        assert!(modifiers(0x2_0042) == [Key::ShiftLeft, Key::AltRight]);
    }

    #[test]
    fn who_pressed_it_is_told() {
        let press = event(KEY_DOWN, Key::Q, 0);
        let mark = MARKER as i64;
        assert!(is(RawEvent { mark, ..press }, None));
        assert!(is(RawEvent { pid: OURS, ..press }, None));
        let other = read(RawEvent { pid: 5, ..press }, OURS);
        assert!(matches!(other, Some(Input::Key { foreign: true, .. })));
        let unknown = read(
            RawEvent {
                key: 0xfff,
                ..press
            },
            OURS,
        );
        assert!(matches!(unknown, Some(Input::Key { foreign: true, .. })));
    }

    #[test]
    fn buttons_are_told() {
        let click = |kind, button| {
            let event = event(kind, Key::A, 0);
            read(RawEvent { button, ..event }, OURS)
        };
        assert!(click(LEFT_DOWN, 0) == Some(Input::Click));
        assert!(click(RIGHT_DOWN, 1) == Some(Input::Click));
        assert!(click(OTHER_DOWN, 2) == Some(Input::Click));
        assert!(click(OTHER_DOWN, 3) == Some(Input::Side(4)));
    }

    #[test]
    fn it_is_started_again_three_times_in_a_minute() {
        let mut restarts = Restarts::default();
        for now in [0, 10_000, 20_000] {
            assert!(restarts.allow(now));
        }
        assert!(!restarts.allow(59_999));
        assert!(restarts.allow(60_000), "the first one is a minute ago");
        assert!(!restarts.allow(60_001));
    }
}
