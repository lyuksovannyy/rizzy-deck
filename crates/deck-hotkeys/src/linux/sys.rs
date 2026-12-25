//! The few system calls the standard library lacks. All `unsafe` code for Linux is here.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const SYN_DROPPED: u16 = 3;
/// The highest key code the kernel has.
pub const MAX_CODE: u16 = 0x2ff;
const KEY_BYTES: usize = MAX_CODE as usize / 8 + 1;
// For `mask_device`.
const _: () = assert!(KEY_BYTES.is_multiple_of(8));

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

/// Whether this process may read a file, without opening it.
pub fn can_read(path: &Path) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the path is a string with a NUL at its end that outlives the call.
    let result =
        unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), libc::R_OK, libc::AT_EACCESS) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Tells when something in a directory appears or changes its permissions.
pub fn watch_dir(path: &std::ffi::CStr) -> io::Result<File> {
    // SAFETY: a plain call; the result is checked.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and has no other owner.
    let file = unsafe { File::from_raw_fd(fd) };
    let events = libc::IN_CREATE | libc::IN_ATTRIB;
    // SAFETY: the path ends in a NUL byte, and the descriptor is open.
    if unsafe { libc::inotify_add_watch(fd, path.as_ptr(), events) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

/// The groups of this process.
pub fn groups() -> Vec<u32> {
    // SAFETY: with a size of 0 it only returns the count.
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    let mut groups = vec![0; usize::try_from(count).unwrap_or(0)];
    // SAFETY: the buffer has room for `count` groups.
    let count = unsafe { libc::getgroups(count.max(0), groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(count).unwrap_or(0));
    // SAFETY: always succeeds.
    groups.push(unsafe { libc::getegid() });
    groups
}

/// One bit for every key code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyBits([u8; KEY_BYTES]);

impl KeyBits {
    pub const ALL: Self = Self([0xff; KEY_BYTES]);
    pub const NONE: Self = Self([0; KEY_BYTES]);

    /// Reads the form sysfs has: hexadecimal numbers as long as the kernel's `long`, the highest
    /// first and without leading zeros.
    pub fn parse(text: &str) -> Option<Self> {
        let mut bits = Self::NONE;
        let size = size_of::<libc::c_ulong>();
        for (index, word) in text.split_whitespace().rev().enumerate() {
            let word = libc::c_ulong::from_str_radix(word, 16).ok()?;
            for (byte, value) in bits.0.iter_mut().skip(index * size).zip(word.to_le_bytes()) {
                *byte = value;
            }
        }
        Some(bits)
    }

    pub fn has(&self, code: u16) -> bool {
        (self.0.get(usize::from(code / 8))).is_some_and(|byte| byte & (1 << (code % 8)) != 0)
    }

    pub fn codes(&self) -> impl Iterator<Item = u16> + '_ {
        (0..=MAX_CODE).filter(|&code| self.has(code))
    }
}

impl FromIterator<u16> for KeyBits {
    fn from_iter<T: IntoIterator<Item = u16>>(codes: T) -> Self {
        let mut bits = Self::NONE;
        for code in codes {
            if let Some(byte) = bits.0.get_mut(usize::from(code / 8)) {
                *byte |= 1 << (code % 8);
            }
        }
        bits
    }
}

/// `_IOC(dir, 'E', number, size)`, as every architecture we build for has it.
const fn request(dir: u32, number: u32, size: usize) -> libc::Ioctl {
    ((dir << 30) | ((size as u32) << 16) | ((b'E' as u32) << 8) | number) as libc::Ioctl
}
const READ: u32 = 2;
const WRITE: u32 = 1;
const GET_NAME: libc::Ioctl = request(READ, 0x06, 256);
const GET_KEYS_DOWN: libc::Ioctl = request(READ, 0x18, KEY_BYTES);
const GET_KEYS: libc::Ioctl = request(READ, 0x20 + EV_KEY as u32, KEY_BYTES);
const GRAB: libc::Ioctl = request(WRITE, 0x90, size_of::<libc::c_int>());
const SET_MASK: libc::Ioctl = request(WRITE, 0x93, size_of::<InputMask>());
const SET_CLOCK: libc::Ioctl = request(WRITE, 0xa0, size_of::<libc::c_int>());

#[repr(C)]
struct InputMask {
    kind: u32,
    size: u32,
    codes: u64,
}

fn check(result: libc::c_int) -> io::Result<usize> {
    usize::try_from(result).map_err(|_| io::Error::last_os_error())
}

/// What an input device is called.
pub fn device_name(device: &File) -> io::Result<String> {
    let mut name = [0u8; 256];
    // SAFETY: the kernel writes at most the 256 bytes of the request.
    let len = check(unsafe { libc::ioctl(device.as_raw_fd(), GET_NAME, name.as_mut_ptr()) })?;
    let name = &name[..len.min(name.len())];
    let end = name.iter().position(|&byte| byte == 0);
    Ok(String::from_utf8_lossy(&name[..end.unwrap_or(name.len())]).into_owned())
}

/// The keys an input device has.
pub fn device_keys(device: &File) -> io::Result<KeyBits> {
    let mut bits = KeyBits::NONE;
    // SAFETY: the kernel writes at most the `KEY_BYTES` of the request.
    check(unsafe { libc::ioctl(device.as_raw_fd(), GET_KEYS, bits.0.as_mut_ptr()) })?;
    Ok(bits)
}

/// The keys that are down now.
pub fn device_keys_down(device: &File) -> io::Result<KeyBits> {
    let mut bits = KeyBits::NONE;
    // SAFETY: as above.
    check(unsafe { libc::ioctl(device.as_raw_fd(), GET_KEYS_DOWN, bits.0.as_mut_ptr()) })?;
    Ok(bits)
}

/// Takes the device away from every other program, or gives it back.
pub fn grab_device(device: &File, on: bool) -> io::Result<()> {
    // SAFETY: the argument is a plain number.
    check(unsafe { libc::ioctl(device.as_raw_fd(), GRAB, libc::c_int::from(on)) }).map(drop)
}

/// Asks the kernel for these keys only, and for nothing but keys.
pub fn mask_device(device: &File, keys: &KeyBits) -> io::Result<()> {
    // The kernel refuses a size that is not a multiple of its `long`.
    let kinds = [1u8 << EV_KEY, 0, 0, 0, 0, 0, 0, 0];
    for (kind, bits) in [(EV_SYN, &kinds[..]), (EV_KEY, &keys.0[..])] {
        let mask = InputMask {
            kind: u32::from(kind),
            size: bits.len() as u32,
            codes: bits.as_ptr() as u64,
        };
        // SAFETY: the mask points at `size` bytes, and both outlive the call.
        check(unsafe { libc::ioctl(device.as_raw_fd(), SET_MASK, &raw const mask) })?;
    }
    Ok(())
}

/// Makes the device stamp its events with the clock that [`Instant`] uses.
pub fn use_monotonic_clock(device: &File) -> io::Result<()> {
    let clock: libc::c_int = libc::CLOCK_MONOTONIC;
    // SAFETY: the kernel reads one int.
    check(unsafe { libc::ioctl(device.as_raw_fd(), SET_CLOCK, &raw const clock) }).map(drop)
}

/// A key event, or a [`EV_SYN`] one.
#[derive(Debug, Clone, Copy)]
pub struct InputEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
    /// On the monotonic clock, if [`use_monotonic_clock`] worked.
    time: Duration,
}

/// Reads the events that are waiting. An empty list means none are; an error, that the device is
/// gone.
pub fn read_events(mut device: &File) -> io::Result<Vec<InputEvent>> {
    const SIZE: usize = size_of::<libc::input_event>();
    let mut buffer = [0u8; SIZE * 64];
    let len = match device.read(&mut buffer) {
        Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
        Ok(len) => len,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let events = buffer[..len].as_chunks::<SIZE>().0.iter().map(|bytes| {
        // SAFETY: the kernel writes whole events, which are plain numbers, and the chunk is as
        // long as one.
        let event = unsafe { bytes.as_ptr().cast::<libc::input_event>().read_unaligned() };
        InputEvent {
            kind: event.type_,
            code: event.code,
            value: event.value,
            time: Duration::new(
                u64::try_from(event.time.tv_sec).unwrap_or(0),
                u32::try_from(event.time.tv_usec).unwrap_or(0).min(999_999) * 1000,
            ),
        }
    });
    Ok(events.collect())
}

/// Converts the kernel's times.
pub struct Clock {
    instant: Instant,
    monotonic: Duration,
}

impl Clock {
    pub fn now() -> Self {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: writes one timespec. This clock always exists.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut time) };
        Self {
            instant: Instant::now(),
            monotonic: Duration::new(
                u64::try_from(time.tv_sec).unwrap_or(0),
                u32::try_from(time.tv_nsec).unwrap_or(0),
            ),
        }
    }

    /// When an event read just now happened.
    pub fn time_of(&self, event: &InputEvent) -> Instant {
        // A device on another clock would give nonsense; then now is as good as it gets.
        let age = (self.monotonic.checked_sub(event.time))
            .filter(|age| *age < Duration::from_secs(5))
            .unwrap_or_default();
        self.instant.checked_sub(age).unwrap_or(self.instant)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn key_bits_hold_every_code() {
        let codes = [1, 97, 0x110, MAX_CODE];
        let bits: KeyBits = codes.into_iter().chain([u16::MAX]).collect();
        assert_eq!(bits.codes().collect::<Vec<_>>(), codes);
        assert!(!bits.has(u16::MAX));
        assert_eq!(KeyBits::ALL.codes().count(), usize::from(MAX_CODE) + 1);
        // As in sysfs: a mouse, with the left button at 0x110, on a 64-bit kernel.
        if cfg!(target_pointer_width = "64") {
            let mouse = KeyBits::parse("ff0000 0 0 0 2\n").unwrap();
            let codes: Vec<_> = (0x110..0x118).collect();
            assert_eq!(
                mouse.codes().collect::<Vec<_>>(),
                [&[1], &codes[..]].concat()
            );
        }
        assert!(KeyBits::parse("x").is_none());
    }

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

    #[test]
    fn event_times_become_instants() {
        let clock = Clock::now();
        let event = |time| InputEvent {
            kind: EV_KEY,
            code: 1,
            value: 1,
            time,
        };
        let age = Duration::from_millis(20);
        let at = clock.time_of(&event(clock.monotonic - age));
        assert_eq!(clock.instant - at, age);
        assert_eq!(clock.time_of(&event(Duration::ZERO)), clock.instant);
    }
}
