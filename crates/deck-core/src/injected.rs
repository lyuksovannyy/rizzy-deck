//! Which input the deck itself sends.
//!
//! What a macro types must not run the user's shortcuts, nor end up in a recording. On Windows and
//! macOS the simulator marks its events with [`MARKER`], which the hook and the event tap skip. The
//! shortcuts that a program registers with the system fire for marked keys all the same, and do not
//! pass the mark on. For them the simulator notes each key, and the shortcuts ask:
//!
//! - **Windows** (`RegisterHotKey`) says when the key was pressed, by a clock that the simulator can
//!   read, too: [`press`] and [`is_echo`].
//! - **macOS** (`RegisterEventHotKey`) says nothing about the key, so what counts is whether it is
//!   held now, or was a moment ago: [`note_key`] and [`was_key_simulated`].

use crate::keys::Key;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The mark of the deck's events: `dwExtraInfo` of `SendInput` on Windows, and
/// `kCGEventSourceUserData` of an event on macOS.
pub const MARKER: usize = 0x727a_646b;

/// How long after a simulated key its shortcut can arrive, in milliseconds. A person who presses the
/// same key right after the macro did is taken for the macro.
const ECHO: u32 = 100;
/// Ticks come in steps of up to 16 ms, so a time may look a little older than it is.
const SLACK: u32 = 16;
/// How long a shortcut without a time may take to arrive after its key. It comes through the main
/// thread, which may be busy.
const DELAY: Duration = Duration::from_millis(250);

static PRESSED: Mutex<Vec<(Key, u32)>> = Mutex::new(Vec::new());
static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

struct Held {
    key: Key,
    /// When it was let go; `None` while it is down.
    released: Option<Instant>,
}

/// Notes that `key` is about to be simulated at `tick`, the milliseconds of the system's own clock
/// (`GetTickCount`), which wraps around.
pub fn press(key: Key, tick: u32) {
    let mut pressed = PRESSED.lock().unwrap_or_else(PoisonError::into_inner);
    pressed.retain(|&(old, at)| old != key && is_near(at, tick));
    pressed.push((key, tick));
}

/// Whether the press of `key` that the system reports for `tick` was simulated.
pub fn is_echo(key: Key, tick: u32) -> bool {
    let pressed = PRESSED.lock().unwrap_or_else(PoisonError::into_inner);
    (pressed.iter()).any(|&(simulated, at)| simulated == key && is_near(at, tick))
}

fn is_near(simulated: u32, reported: u32) -> bool {
    reported.wrapping_add(SLACK).wrapping_sub(simulated) <= ECHO + SLACK
}

/// Notes that this process presses a key or lets it go. Call it before the event is sent.
pub fn note_key(key: Key, down: bool) {
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    note(&mut held, key, down, Instant::now());
}

/// Whether this process holds the key, or did a moment ago.
pub fn was_key_simulated(key: Key) -> bool {
    let held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    is_recent(&held, key, Instant::now())
}

fn note(keys: &mut Vec<Held>, key: Key, down: bool, now: Instant) {
    keys.retain(|it| it.key != key && is_current(it, now));
    let released = (!down).then_some(now);
    keys.push(Held { key, released });
}

fn is_recent(keys: &[Held], key: Key, now: Instant) -> bool {
    keys.iter().any(|it| it.key == key && is_current(it, now))
}

fn is_current(held: &Held, now: Instant) -> bool {
    let released = held.released;
    released.is_none_or(|at| now.saturating_duration_since(at) < DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shortcut_right_after_a_simulated_key_is_an_echo() {
        // Keys that no other test uses, as the list is shared.
        let (key, other) = (Key::F23, Key::F24);
        press(key, 1_000);
        assert!(is_echo(key, 1_000) && is_echo(key, 1_090));
        assert!(is_echo(key, 990), "the clock is coarse");
        assert!(!is_echo(other, 1_000));
        assert!(!is_echo(key, 1_200), "the user");
        assert!(!is_echo(key, 900));
        // The clock starts again after 49 days.
        press(key, u32::MAX - 5);
        assert!(is_echo(key, 20));
        assert!(!is_echo(key, 200));
    }

    #[test]
    fn a_simulated_key_is_known_for_a_moment() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut keys = Vec::new();
        assert!(!is_recent(&keys, Key::F1, start));
        note(&mut keys, Key::F1, true, start);
        assert!(is_recent(&keys, Key::F1, at(60_000)), "still held");
        assert!(!is_recent(&keys, Key::F2, start));
        note(&mut keys, Key::F1, false, at(60_000));
        assert!(is_recent(&keys, Key::F1, at(60_100)), "on its way");
        assert!(!is_recent(&keys, Key::F1, at(61_000)), "the user's now");
        note(&mut keys, Key::F2, true, at(61_000));
        assert_eq!(keys.len(), 1, "old ones are forgotten");
    }
}
