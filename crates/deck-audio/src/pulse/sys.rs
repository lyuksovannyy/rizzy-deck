//! The two system calls the stream threads need besides reading and writing: waiting for a socket and
//! an event at the same time, and raising the event from any thread.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Duration;

/// An event that one thread raises and another waits for with [`wait`].
#[derive(Debug)]
pub struct Event(OwnedFd);

impl Event {
    /// An event that is not raised.
    pub fn new() -> io::Result<Self> {
        // SAFETY: takes plain integers.
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor was just made, and nobody else owns it.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// Raises it. Never blocks, so the mix thread may do it.
    pub fn raise(&self) {
        let one = 1u64;
        // SAFETY: writes the eight bytes of `one`. It fails only when the counter is full, and then
        // the event is raised already.
        let _ = unsafe { libc::write(self.0.as_raw_fd(), (&raw const one).cast(), 8) };
    }

    /// Lowers it again.
    pub fn clear(&self) {
        let mut count = 0u64;
        // SAFETY: reads at most eight bytes into `count`. It fails only when it is not raised.
        let _ = unsafe { libc::read(self.0.as_raw_fd(), (&raw mut count).cast(), 8) };
    }
}

/// What [`wait`] saw. That the socket can be written shows itself in the next attempt.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ready {
    pub readable: bool,
    pub event: bool,
}

/// Waits until the socket can be read, or written if `write` is wanted, or `event` is raised, at most
/// for `limit`.
pub fn wait(socket: RawFd, write: bool, event: &Event, limit: Duration) -> io::Result<Ready> {
    let events = if write {
        libc::POLLIN | libc::POLLOUT
    } else {
        libc::POLLIN
    };
    let mut fds = [
        libc::pollfd {
            fd: socket,
            events,
            revents: 0,
        },
        libc::pollfd {
            fd: event.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let limit = libc::c_int::try_from(limit.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `fds` is an array of two entries that outlives the call.
    if unsafe { libc::poll(fds.as_mut_ptr(), 2, limit) } < 0 {
        let error = io::Error::last_os_error();
        return match error.kind() {
            io::ErrorKind::Interrupted => Ok(Ready::default()),
            _ => Err(error),
        };
    }
    Ok(Ready {
        // A hang-up or an error shows itself in the next read.
        readable: fds[0].revents & !libc::POLLOUT != 0,
        event: fds[1].revents != 0,
    })
}

/// The numeric id of the user.
pub fn user_id() -> u32 {
    // SAFETY: takes no arguments and cannot fail.
    unsafe { libc::getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn an_event_ends_the_wait_until_it_is_cleared() {
        let (socket, _other) = UnixStream::pair().unwrap();
        let event = Event::new().unwrap();
        let look = || wait(socket.as_raw_fd(), false, &event, Duration::ZERO).unwrap();
        assert!(!look().event);
        event.raise();
        event.raise();
        assert!(look().event && !look().readable);
        event.clear();
        assert!(!look().event);
        // Room to write ends the wait, too, which would last a minute otherwise.
        let start = std::time::Instant::now();
        let limit = Duration::from_secs(60);
        let ready = wait(socket.as_raw_fd(), true, &event, limit).unwrap();
        assert!(!ready.readable && start.elapsed() < limit / 2);
    }
}
