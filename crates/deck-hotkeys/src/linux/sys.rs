//! The one system call the standard library lacks. All `unsafe` code for Linux is here.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Wakes a thread that is in [`poll`].
pub struct Waker(UnixStream);

impl Waker {
    /// The waker, and the end for the sleeping thread.
    pub fn new() -> io::Result<(Self, UnixStream)> {
        let (ours, theirs) = UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        theirs.set_nonblocking(true)?;
        Ok((Self(ours), theirs))
    }

    pub fn wake(&self) {
        // A full pipe wakes it as well.
        let _ = (&self.0).write(&[0]);
    }
}

/// Empties a non-blocking file whose content does not matter.
pub fn drain(mut file: impl Read) {
    let mut buffer = [0; 4096];
    while file.read(&mut buffer).is_ok_and(|len| len > 0) {}
}

/// Waits until one of the files can be read or is closed, and tells which.
pub fn poll(files: &[BorrowedFd<'_>], timeout: Option<Duration>) -> io::Result<Vec<bool>> {
    let mut fds: Vec<_> = files
        .iter()
        .map(|file| libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let millis = timeout.map_or(-1, |timeout| {
        i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX)
    });
    // SAFETY: the pointer and length describe `fds`, and the borrowed files stay open.
    let count = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
    if count < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
        return Ok(vec![false; files.len()]);
    }
    Ok(fds.iter().map(|fd| fd.revents != 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn a_waker_ends_the_wait() {
        let (waker, end) = Waker::new().unwrap();
        let wait = |millis| poll(&[end.as_fd()], Some(Duration::from_millis(millis))).unwrap();
        assert_eq!(wait(0), [false]);
        waker.wake();
        waker.wake();
        assert_eq!(wait(5000), [true]);
        drain(&end);
        assert_eq!(wait(0), [false]);
    }
}
