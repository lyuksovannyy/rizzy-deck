//! What this crate asks from a Wayland compositor. Everything here is pure Rust; libwayland is not
//! needed.

pub(crate) mod clipboard;
pub(crate) mod keyboard;
pub(crate) mod typing;

use crate::error::{InputError, Result};
use parking_lot::Mutex;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::time::Instant;
use wayland_client::{Connection, DispatchError, EventQueue, backend::WaylandError};

const SERVICE: &str = "the Wayland compositor";

/// Held while text is typed, for which the compositor may show a keymap that was made for that text,
/// and while the keymap is read, which would get that one.
pub(crate) static KEYMAP: Mutex<()> = Mutex::new(());

/// Connects to the compositor of the session.
pub(crate) fn connect() -> Result<Connection> {
    Connection::connect_to_env().map_err(|error| InputError::service(SERVICE, error))
}

pub(crate) fn error(error: impl std::fmt::Display) -> InputError {
    InputError::service(SERVICE, error)
}

/// Handles events until `done` says so or the deadline passes. Returns what `done` said last.
pub(crate) fn dispatch_until<State>(
    queue: &mut EventQueue<State>,
    state: &mut State,
    deadline: Option<Instant>,
    mut done: impl FnMut(&mut State) -> bool,
) -> Result<bool, DispatchError> {
    loop {
        queue.dispatch_pending(state)?;
        if done(state) {
            queue.flush()?;
            return Ok(true);
        }
        queue.flush()?;
        // `None` means that there are events to dispatch already.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let timeout = match deadline {
            Some(at) => {
                let left = at.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(false);
                }
                Timespec::try_from(left).ok()
            }
            None => None,
        };
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(error) => return Err(WaylandError::Io(error.into()).into()),
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
    }
}
