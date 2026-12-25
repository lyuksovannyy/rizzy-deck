//! Which input the deck itself sends.
//!
//! What a macro types must not run the user's shortcuts, nor end up in a recording. On Windows and
//! macOS the simulator marks its events with [`MARKER`], which the hook and the event tap skip.
//! `RegisterHotKey` on Windows fires for marked keys all the same and does not pass the mark on. For
//! it the simulator notes each key with [`press`], and the shortcuts ask [`is_echo`].

use crate::keys::Key;
use std::sync::{Mutex, PoisonError};

/// The mark of the deck's events: `dwExtraInfo` of `SendInput` on Windows, and
/// `kCGEventSourceUserData` of an event on macOS.
pub const MARKER: usize = 0x727a_646b;

/// How long after a simulated key its shortcut can arrive, in milliseconds. A person who presses the
/// same key right after the macro did is taken for the macro.
const ECHO: u32 = 100;
/// Ticks come in steps of up to 16 ms, so a time may look a little older than it is.
const SLACK: u32 = 16;

static PRESSED: Mutex<Vec<(Key, u32)>> = Mutex::new(Vec::new());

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
}
