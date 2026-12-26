//! Pipes between applications, with limits: the other end may be slow, stuck or endless.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::OFlags;
use rustix::io::Errno;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::time::Instant;

/// Waits until one of the files can be read or the deadline passes. Which of them can.
pub(super) fn wait<const N: usize>(
    files: [&dyn AsFd; N],
    deadline: Option<Instant>,
) -> std::io::Result<[bool; N]> {
    loop {
        let timeout = match deadline {
            Some(at) => {
                let left = at.saturating_duration_since(Instant::now());
                Some(Timespec::try_from(left).map_err(std::io::Error::other)?)
            }
            None => None,
        };
        let borrowed = files.map(|file| file.as_fd());
        let mut fds = std::array::from_fn::<_, N, _>(|index| {
            PollFd::from_borrowed_fd(borrowed[index], PollFlags::IN)
        });
        match poll(&mut fds, timeout.as_ref()) {
            Ok(_) => {
                return Ok(std::array::from_fn(|index| {
                    !fds[index].revents().is_empty()
                }));
            }
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Reads a pipe to its end, unless it takes too long (`TimedOut`) or is too long (`FileTooLarge`).
pub(super) fn read_all(fd: OwnedFd, limit: usize, deadline: Instant) -> std::io::Result<Vec<u8>> {
    let mut file = File::from(fd);
    let mut data = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let [ready] = wait([&file], Some(deadline))?;
        if !ready {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        match file.read(&mut buffer)? {
            0 => return Ok(data),
            count if data.len() + count > limit => {
                return Err(std::io::ErrorKind::FileTooLarge.into());
            }
            count => data.extend_from_slice(&buffer[..count]),
        }
    }
}

/// Writes everything, however slowly the other side reads.
pub(super) fn write_all(fd: OwnedFd, data: &[u8]) -> std::io::Result<()> {
    // The application made the pipe. If it did so with O_NONBLOCK, this end has the flag too, and
    // writing would stop when the pipe is full.
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags - OFlags::NONBLOCK)?;
    File::from(fd).write_all(data)
}

/// Wakes up a thread that [`wait`]s for a file.
pub(super) struct Waker(OwnedFd);

/// The end of a [`Waker`] to wait for.
pub(super) struct Woken(OwnedFd);

pub(super) fn waker() -> std::io::Result<(Waker, Woken)> {
    use rustix::pipe::PipeFlags;
    let (reader, writer) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
    Ok((Waker(writer), Woken(reader)))
}

impl Waker {
    pub fn wake(&self) {
        // When the pipe is full, the thread is awake already.
        let _ = rustix::io::write(&self.0, &[1]);
    }
}

impl Woken {
    /// Forgets that it was woken.
    pub fn clear(&self) {
        let mut buffer = [0; 64];
        while rustix::io::read(&self.0, &mut buffer).is_ok_and(|count| count == buffer.len()) {}
    }
}

impl AsFd for Woken {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn pipes_are_read_to_the_end_or_the_limit() {
        let read = |data: &'static [u8], limit| {
            let (reader, writer) = rustix::pipe::pipe().unwrap();
            File::from(writer).write_all(data).unwrap();
            read_all(reader, limit, soon())
        };
        assert_eq!(read(b"hello", 5).unwrap(), b"hello");
        let too_long = read(b"hello", 4).unwrap_err();
        assert_eq!(too_long.kind(), std::io::ErrorKind::FileTooLarge);

        let (reader, _writer) = rustix::pipe::pipe().unwrap();
        let stuck = read_all(reader, 10, Instant::now()).unwrap_err();
        assert_eq!(stuck.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn non_blocking_pipes_get_everything() {
        let data: Vec<u8> = (0..200_000).map(|index| index as u8).collect();
        let (reader, writer) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::NONBLOCK).unwrap();
        let written = data.clone();
        let writing = std::thread::spawn(move || write_all(writer, &written));
        // The pipe is full before anybody reads.
        std::thread::sleep(Duration::from_millis(50));
        let read = read_all(reader, usize::MAX, soon());
        writing.join().unwrap().unwrap();
        assert!(read.unwrap() == data);
    }

    #[test]
    fn a_waker_wakes_once() {
        let (waker, woken) = waker().unwrap();
        waker.wake();
        waker.wake();
        assert_eq!(wait([&woken], Some(soon())).unwrap(), [true]);
        woken.clear();
        assert_eq!(wait([&woken], Some(Instant::now())).unwrap(), [false]);
    }
}
