//! A clock that reads the same in Discord's process and in the app's.
//!
//! `std::time::Instant` says nothing about its origin, so timestamps that cross the process
//! boundary use the system's monotonic clock directly. It is the one `Instant` is built on, which
//! lets the receiver turn them into `MediaClock` times with a fixed offset.

/// Nanoseconds of the system's monotonic clock, since an unspecified moment before this boot's
/// first process.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn now_ns() -> u64 {
    crate::sys::monotonic_ns(libc::CLOCK_MONOTONIC)
}

/// Nanoseconds of the system's monotonic clock, since an unspecified moment before this boot's
/// first process.
#[cfg(target_os = "macos")]
pub fn now_ns() -> u64 {
    crate::sys::monotonic_ns(libc::CLOCK_UPTIME_RAW)
}

/// Nanoseconds of the system's monotonic clock, since an unspecified moment before this boot's
/// first process.
#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_os = "macos"))
))]
pub fn now_ns() -> u64 {
    crate::sys::monotonic_ns(libc::CLOCK_MONOTONIC)
}

/// Nanoseconds of the system's monotonic clock, since an unspecified moment before this boot's
/// first process.
#[cfg(windows)]
pub fn now_ns() -> u64 {
    crate::sys::monotonic_ns()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::now_ns;

    #[test]
    fn runs_at_the_speed_of_instant() {
        let (a, start) = (now_ns(), Instant::now());
        std::thread::sleep(Duration::from_millis(30));
        let (b, passed) = (now_ns(), start.elapsed());
        let ours = Duration::from_nanos(b - a);
        assert!(ours >= Duration::from_millis(30));
        assert!(ours.abs_diff(passed) < Duration::from_millis(5));
    }
}
