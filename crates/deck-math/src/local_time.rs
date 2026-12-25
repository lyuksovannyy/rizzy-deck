//! Unix time to local wall-clock time through the operating system: the only FFI of this crate.
//!
//! * Linux and other Unix systems: `localtime_r` from the C library `std` already links.
//! * macOS: the same code; not run on this OS yet.
//! * Windows: `SystemTimeToTzSpecificLocalTime` from `kernel32`; not run on this OS yet.
//! * Anything else: UTC, as there is no portable way to ask for the zone.

#![allow(unsafe_code)]

use crate::date::DateTime;

/// The local wall-clock time at a Unix time, or `None` outside the years 1 to 9999.
///
/// If the system cannot convert a time that is in range, it is returned in UTC.
pub(crate) fn local(unix_time: i64) -> Option<DateTime> {
    let utc = DateTime::from_seconds(unix_time)?;
    imp::local(unix_time, utc).or(Some(utc))
}

#[cfg(unix)]
mod imp {
    use std::ffi::{c_char, c_int, c_long};

    use crate::date::{Date, DateTime};

    /// `struct tm` as glibc, musl, Bionic, macOS and the BSDs lay it out.
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }

    // `time_t` is a C `long` on every 64-bit Unix.
    unsafe extern "C" {
        fn tzset();
        fn localtime_r(time: *const c_long, result: *mut Tm) -> *mut Tm;
    }

    pub fn local(unix_time: i64, _utc: DateTime) -> Option<DateTime> {
        let time = c_long::try_from(unix_time).ok()?;
        let mut tm = Tm {
            sec: 0,
            min: 0,
            hour: 0,
            mday: 0,
            mon: 0,
            year: 0,
            wday: 0,
            yday: 0,
            isdst: 0,
            gmtoff: 0,
            zone: std::ptr::null(),
        };
        // SAFETY: `tzset` has no arguments; it reads `TZ`, which no thread may modify concurrently, a
        // condition `std::env::set_var` already puts on its (unsafe) callers. Both pointers given to
        // `localtime_r` are valid for the call, and `Tm` matches the C layout.
        let converted = unsafe {
            tzset();
            !localtime_r(&time, &mut tm).is_null()
        };
        if !converted {
            return None;
        }
        let date = Date::new(
            tm.year.checked_add(1900)?,
            u8::try_from(tm.mon + 1).ok()?,
            u8::try_from(tm.mday).ok()?,
        )?;
        // A leap second (60) is shown as the last regular one.
        DateTime::new(
            date,
            u8::try_from(tm.hour).ok()?,
            u8::try_from(tm.min).ok()?,
            u8::try_from(tm.sec.min(59)).ok()?,
        )
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use crate::date::{Date, DateTime};

    /// `SYSTEMTIME`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const c_void,
            universal: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }

    pub fn local(_unix_time: i64, utc: DateTime) -> Option<DateTime> {
        let (hour, minute, second) = utc.time();
        let universal = SystemTime {
            year: u16::try_from(utc.date.year()).ok()?,
            month: utc.date.month().into(),
            day: utc.date.day().into(),
            hour: hour.into(),
            minute: minute.into(),
            second: second.into(),
            ..SystemTime::default()
        };
        let mut local = SystemTime::default();
        // SAFETY: a null zone selects the active one; both `SYSTEMTIME` pointers are valid for the call and
        // `SystemTime` matches the C layout.
        let ok =
            unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &universal, &mut local) };
        if ok == 0 {
            return None;
        }
        let date = Date::new(
            local.year.into(),
            u8::try_from(local.month).ok()?,
            u8::try_from(local.day).ok()?,
        )?;
        DateTime::new(
            date,
            u8::try_from(local.hour).ok()?,
            u8::try_from(local.minute).ok()?,
            u8::try_from(local.second).ok()?,
        )
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use crate::date::DateTime;

    pub fn local(_unix_time: i64, _utc: DateTime) -> Option<DateTime> {
        None
    }
}
