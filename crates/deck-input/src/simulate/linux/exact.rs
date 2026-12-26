//! Pressing a key and knowing when the desktop has handled it.
//!
//! A key written to `/dev/uinput` reaches the desktop some time later, and nothing says when. While
//! one of our own shortcuts is lifted, that is not good enough: it has to be back as soon as the key
//! is through. KWin's fake input protocol and the XTEST extension answer once they are done.

use crate::error::{InputError, Result};
use crate::session::Session;
use crate::wayland::typing::KwinKeys;
use deck_core::keys::Key;

/// A connection that presses keys and returns once they are handled.
pub(crate) trait ExactKeys: Send {
    /// Whether the other side still answers.
    fn is_alive(&mut self) -> bool;
    /// Presses or releases a key.
    fn press(&mut self, key: Key, down: bool) -> Result<()>;
}

type Open = Box<dyn FnMut() -> Result<Box<dyn ExactKeys>> + Send>;

/// Opens the connection when it is needed, and again after it broke.
pub(super) struct Exact {
    open: Open,
    keys: Option<Box<dyn ExactKeys>>,
    /// This session has no such way.
    is_missing: bool,
}

impl Exact {
    pub fn new(open: impl FnMut() -> Result<Box<dyn ExactKeys>> + Send + 'static) -> Self {
        Self {
            open: Box::new(open),
            keys: None,
            is_missing: false,
        }
    }

    /// The way of this session.
    pub fn for_session() -> Self {
        Self::new(|| {
            let session = Session::from_env();
            if session.is_x11() {
                Ok(Box::new(super::x11::Xtest::open()?))
            } else if session.wayland {
                Ok(Box::new(KwinKeys::open()?))
            } else {
                Err(InputError::unsupported(
                    "pressing keys and waiting for the desktop",
                    "there is no display server",
                ))
            }
        })
    }

    pub fn is_ready(&mut self) -> bool {
        if self.keys.as_mut().is_some_and(|keys| keys.is_alive()) {
            return true;
        }
        self.keys = None;
        if self.is_missing {
            return false;
        }
        match (self.open)() {
            Ok(keys) => self.keys = Some(keys),
            Err(error) => {
                log::debug!("keys of our own shortcuts take the usual way: {error}");
                // Anything else may pass, such as a compositor that is starting again.
                self.is_missing = matches!(error, InputError::Unsupported(_));
            }
        }
        self.keys.is_some()
    }

    pub fn press(&mut self, key: Key, down: bool) -> Result<()> {
        match &mut self.keys {
            Some(keys) => keys.press(key, down),
            // The desktop lets go of the keys of a connection that ends.
            None if !down => Ok(()),
            None => Err(InputError::service(
                "the desktop",
                "the connection for pressing keys ended",
            )),
        }
    }
}
