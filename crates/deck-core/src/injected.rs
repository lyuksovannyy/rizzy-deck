//! Input that this process simulates, so that it does not take it for the user's.
//!
//! Hooks and event taps see simulated input like any other, and tell it by [`MARKER`]. The
//! shortcuts that macOS registers for a program come without marks, so whoever simulates a key says
//! so with [`note_key`], and whoever gets such a shortcut asks [`was_key_simulated`].

use crate::keys::Key;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

/// Marks a simulated event: `dwExtraInfo` with `SendInput` on Windows, and
/// `kCGEventSourceUserData` on macOS.
pub const MARKER: usize = 0x727a_646b;

/// How long a shortcut may take to arrive after its key. It comes through the main thread, which may
/// be busy.
const DELAY: Duration = Duration::from_millis(250);

struct Pressed {
    key: Key,
    /// When it was let go; `None` while it is down.
    released: Option<Instant>,
}

static KEYS: Mutex<Vec<Pressed>> = Mutex::new(Vec::new());

/// Notes that this process presses a key or lets it go. Call it before the event is sent.
pub fn note_key(key: Key, down: bool) {
    let mut keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
    note(&mut keys, key, down, Instant::now());
}

/// Whether this process holds the key, or did a moment ago.
pub fn was_key_simulated(key: Key) -> bool {
    let keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
    is_recent(&keys, key, Instant::now())
}

fn note(keys: &mut Vec<Pressed>, key: Key, down: bool, now: Instant) {
    keys.retain(|it| it.key != key && is_current(it, now));
    let released = (!down).then_some(now);
    keys.push(Pressed { key, released });
}

fn is_recent(keys: &[Pressed], key: Key, now: Instant) -> bool {
    keys.iter().any(|it| it.key == key && is_current(it, now))
}

fn is_current(pressed: &Pressed, now: Instant) -> bool {
    let released = pressed.released;
    released.is_none_or(|at| now.saturating_duration_since(at) < DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;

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
