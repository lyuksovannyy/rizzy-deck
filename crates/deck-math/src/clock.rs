//! Where "now" comes from.

use crate::date::DateTime;

/// The source of the current time and of the local time zone.
///
/// The calculator asks for the time only when an input mentions it, so a test or a UI preview can inject a
/// [`FixedClock`].
pub trait Clock: Send + Sync {
    /// The current Unix time in whole seconds.
    fn unix_time(&self) -> i64;

    /// What a local wall clock shows at a Unix time, or `None` outside the supported years.
    fn local(&self, unix_time: i64) -> Option<DateTime>;
}

/// The operating system's clock and time zone.
///
/// The time zone is read again on every call, so daylight saving and zone changes are picked up.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_time(&self) -> i64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_secs()).unwrap_or(i64::MAX),
        }
    }

    fn local(&self, unix_time: i64) -> Option<DateTime> {
        crate::local_time::local(unix_time)
    }
}

/// A clock that stands still, at a fixed offset from UTC.
#[derive(Clone, Copy, Debug)]
pub struct FixedClock {
    unix_time: i64,
    offset_seconds: i32,
}

impl FixedClock {
    /// A clock that shows `local` forever, in a zone without an offset from UTC.
    #[must_use]
    pub fn new(local: DateTime) -> Self {
        Self {
            unix_time: local.to_seconds(),
            offset_seconds: 0,
        }
    }

    /// A clock stopped at a Unix time, in a zone `offset_seconds` ahead of UTC.
    #[must_use]
    pub fn at_unix(unix_time: i64, offset_seconds: i32) -> Self {
        Self {
            unix_time,
            offset_seconds,
        }
    }
}

impl Clock for FixedClock {
    fn unix_time(&self) -> i64 {
        self.unix_time
    }

    fn local(&self, unix_time: i64) -> Option<DateTime> {
        DateTime::from_seconds(unix_time.checked_add(i64::from(self.offset_seconds))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_within_a_day_of_utc() {
        let clock = SystemClock;
        let now = clock.unix_time();
        let local = clock.local(now).unwrap();
        assert!((local.to_seconds() - now).abs() <= 86_400);
        assert_eq!(clock.local(i64::MAX), None);
        assert_eq!(clock.local(i64::MIN), None);
    }

    #[test]
    fn fixed_clock_applies_its_offset() {
        let clock = FixedClock::at_unix(0, 3600);
        assert_eq!(clock.local(0).unwrap().to_string(), "1970-01-01 01:00");
    }
}
