//! Where key events come from. Everything here is private to the crate, but the fake keyboard.
//!
//! | System | Source | Status |
//! |---|---|---|
//! | Linux | the devices in `/dev/input`, read and never grabbed | the logic is tested without a device |
//! | Windows | raw input | not run on this OS yet |
//! | macOS | an event tap that only listens | not run on this OS yet |

#[cfg(any(target_os = "macos", windows, test))]
mod down;
#[cfg(any(test, feature = "testing"))]
mod fake;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "calls macOS")]
mod macos;
#[cfg(any(target_os = "macos", test))]
mod macos_events;
#[cfg(windows)]
#[expect(unsafe_code, reason = "calls Windows")]
mod windows;
#[cfg(any(windows, test))]
mod windows_events;

#[cfg(any(test, feature = "testing"))]
pub use fake::FakeSource;

use crate::Setup;
use crate::levels::{AltGr, Levels, TableLevels};
use crate::vault::{Code, RingWriter};
use deck_core::keys::Key;
use deck_core::platform::input_devices_allowed;
use deck_layout::Layout;
use std::sync::Arc;

/// Watches a keyboard and the mouse buttons. It never keeps an event from anybody.
pub(crate) trait KeySource: Send {
    /// Whether [`Self::start`] can work, without reading an event.
    fn access(&self) -> Result<(), Setup>;
    /// Whether keys can be pressed. If not, nothing could be fixed, so nothing is read.
    fn can_press(&self) -> Result<(), Setup> {
        Ok(())
    }
    /// The group through which this process may read the keyboard, if that is how it works here.
    fn group(&self) -> Option<String> {
        None
    }
    /// Asks for what [`Self::access`] misses, where the system has a dialog for it: macOS.
    fn request_access(&self) {}
    /// Starts to write events to the ring, paused at first.
    fn start(&mut self, ring: RingWriter) -> Result<(), Setup>;
    /// Makes the system stop delivering events. What waits in the system is thrown away, and nothing
    /// is written to the ring after it returns.
    fn pause(&mut self);
    /// Makes the system deliver events, from now on.
    fn resume(&mut self) -> Result<Held, Setup>;
    /// Hands over what the system has reported so far.
    fn catch_up(&mut self) {}
    /// Closes everything. After it returns nothing is written to the ring.
    fn stop(&mut self);
    /// Whether the user holds any key. Keys of the deck do not count.
    fn any_key_down(&self) -> Result<bool, Setup>;
    /// Whether Caps Lock is on, if the source can tell.
    fn caps_lock(&self) -> Option<bool> {
        None
    }
    /// Whether it still may read. Asked every few seconds, so it has to be quick.
    fn check(&self) -> Result<(), Setup> {
        Ok(())
    }
    /// Whether the system has stopped it so often that it gave up.
    fn has_given_up(&self) -> bool {
        false
    }
    /// Whether each repetition of a held key is reported, as the focused app gets it. If not, nobody
    /// knows how often the app has repeated it.
    fn counts_repeats(&self) -> bool {
        false
    }
    /// What tells the characters of the keys. Called on the thread of the worker.
    fn levels(&self, layouts: &Arc<[Layout]>) -> Result<Box<dyn Levels>, Setup> {
        Ok(Box::new(TableLevels::new(layouts.clone(), AltGr::Right)))
    }
}

/// What was held when the reading began.
#[derive(Clone, Default)]
pub(crate) struct Held {
    /// Only the modifiers: no other key matters, and none is told.
    pub(crate) modifiers: Vec<Key>,
    /// Whether Caps Lock was on, if the source can tell.
    pub(crate) caps_lock: Option<bool>,
}

/// What a source tells. It has no `Debug`, so that it cannot be printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    Key {
        code: Code,
        down: bool,
        /// The system repeats a key that is held.
        repeat: bool,
        /// Another program made it up.
        foreign: bool,
    },
    /// The left, right or middle mouse button, or a tap.
    Click,
    /// Another mouse button, by its number.
    Side(u8),
    /// Caps Lock went on or off, from a source that does not report its key.
    CapsLock(bool),
    /// Events are missing before this one. Ask for the held keys again.
    Lost,
}

#[cfg(test)]
impl Input {
    pub(crate) fn key(key: Key, down: bool) -> Self {
        Self::Key {
            code: key.into(),
            down,
            repeat: false,
            foreign: false,
        }
    }
}

/// The source of this system. Opens nothing.
pub(crate) fn open() -> Box<dyn KeySource> {
    if !input_devices_allowed() || !may_read_here() {
        return Box::new(Missing(Setup::Forbidden));
    }
    #[cfg(target_os = "linux")]
    return Box::new(linux::Evdev::default());
    #[cfg(windows)]
    return Box::new(windows::RawInput::default());
    #[cfg(target_os = "macos")]
    return Box::new(macos::EventTap::default());
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Box::new(Missing(Setup::Unsupported))
}

/// No test reads the keyboard of whoever runs it, unless they ask for it with this variable. For
/// everybody else than a test it is always fine.
fn may_read_here() -> bool {
    !cfg!(test) || std::env::var_os("RIZZY_DECK_READ_MY_KEYS").is_some_and(|value| value == "1")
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

    fn pause(&mut self) {}

    fn resume(&mut self) -> Result<Held, Setup> {
        Err(self.0.clone())
    }

    fn stop(&mut self) {}

    fn any_key_down(&self) -> Result<bool, Setup> {
        Err(self.0.clone())
    }
}
