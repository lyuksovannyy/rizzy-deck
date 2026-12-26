//! When a shortcut of `RegisterHotKey` is let go. Windows does not report it, so the state of the key
//! is asked for. Apart from the calls to Windows, so that it is tested on every system.

use std::time::{Duration, Instant};

/// Windows changes the state of a key a moment after the hook has heard of it.
const SETTLES: Duration = Duration::from_millis(20);

/// Whether the state of a key that the user holds can be believed.
///
/// The deck may press and release the same key meanwhile. Windows has one state for both, so the key
/// then reads as up although the user still holds it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Reading {
    /// The deck has not touched the key.
    #[default]
    Sure,
    /// The deck holds it.
    Ours,
    /// The deck let go of it then. The user's own key makes it read as down again when it repeats.
    LetGo(Instant),
}

impl Reading {
    /// The deck pressed the key or let it go.
    pub fn sent(&mut self, down: bool, now: Instant) {
        *self = if down { Self::Ours } else { Self::LetGo(now) };
    }

    /// Whether the user has let go of the key, which reads as `is_down` now. `hears_releases` says
    /// that the hook reports the release otherwise.
    pub fn is_over(&mut self, is_down: bool, hears_releases: bool, now: Instant) -> bool {
        if let Self::LetGo(at) = *self
            && is_down
            && now.saturating_duration_since(at) >= SETTLES
        {
            *self = Self::Sure;
        }
        !is_down && (*self == Self::Sure || !hears_releases)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(25);

    #[test]
    fn a_key_that_the_deck_did_not_touch_is_believed() {
        let (mut reading, now) = (Reading::default(), Instant::now());
        assert!(!reading.is_over(true, true, now));
        assert!(reading.is_over(false, true, now));
    }

    #[test]
    fn our_own_release_does_not_end_the_users_hold() {
        let (mut reading, now) = (Reading::default(), Instant::now());
        reading.sent(true, now);
        assert!(!reading.is_over(true, true, now));
        reading.sent(false, now + TICK);
        // Read before Windows has noted the release: that says nothing about the user.
        assert!(!reading.is_over(true, true, now + TICK));
        assert!(!reading.is_over(false, true, now + 2 * TICK));
        // The user's key repeats, and then it goes up unseen.
        assert!(!reading.is_over(true, true, now + 3 * TICK));
        assert!(reading.is_over(false, true, now + 4 * TICK));
    }

    #[test]
    fn a_release_that_the_hook_cannot_see_still_ends_it() {
        let (mut reading, now) = (Reading::default(), Instant::now());
        reading.sent(true, now);
        reading.sent(false, now);
        assert!(!reading.is_over(false, true, now + TICK));
        assert!(reading.is_over(false, false, now + TICK), "the lock screen");
    }
}
