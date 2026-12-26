//! Where key events come from. Everything here is private to the crate, but the fake keyboard.
//!
//! There is no source for a real keyboard yet. It goes in last, after the vault, the gate and the
//! guard of the lock screen.

// The worker that uses it does not exist yet.
#![cfg_attr(not(test), allow(dead_code))]

#[cfg(any(test, feature = "testing"))]
mod fake;

#[cfg(any(test, feature = "testing"))]
pub use fake::FakeSource;

use crate::Setup;
use crate::vault::RingWriter;
use deck_core::keys::Key;
use deck_core::platform::input_devices_allowed;

/// Watches a keyboard and the mouse buttons. It never keeps an event from anybody.
pub(crate) trait KeySource: Send {
    /// Whether [`Self::start`] can work, without reading an event.
    fn access(&self) -> Result<(), Setup>;
    /// Asks for what [`Self::access`] misses, where the system has a dialog for it: macOS.
    fn request_access(&self) {}
    /// Starts to write events to the ring, paused at first.
    fn start(&mut self, ring: RingWriter) -> Result<(), Setup>;
    /// Makes the system stop delivering events, or deliver them again. Events that wait in the
    /// system are thrown away both times.
    fn pause(&mut self, paused: bool);
    /// Closes everything. After it returns nothing is written to the ring.
    fn stop(&mut self);
    /// Whether the user holds any key. Keys of the deck do not count.
    fn any_key_down(&self) -> Result<bool, Setup>;
}

/// What a source tells. It has no `Debug`, so that it cannot be printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    Key {
        key: Key,
        down: bool,
        /// The system repeats a key that is held.
        repeat: bool,
        /// Another program made it up.
        foreign: bool,
    },
    /// The left, right or middle mouse button, or a tap.
    Click,
    /// Events are missing before this one. Ask for the held keys again.
    Lost,
}

/// The source of this system. Opens nothing.
pub(crate) fn open() -> Box<dyn KeySource> {
    Box::new(Missing(if input_devices_allowed() {
        Setup::Unsupported
    } else {
        Setup::Forbidden
    }))
}

/// In place of a source that must not or cannot be used.
struct Missing(Setup);

impl KeySource for Missing {
    fn access(&self) -> Result<(), Setup> {
        Err(self.0.clone())
    }

    fn start(&mut self, _ring: RingWriter) -> Result<(), Setup> {
        self.access()
    }

    fn pause(&mut self, _paused: bool) {}

    fn stop(&mut self) {}

    fn any_key_down(&self) -> Result<bool, Setup> {
        Err(self.0.clone())
    }
}
