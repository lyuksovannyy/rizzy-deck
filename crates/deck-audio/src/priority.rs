//! Getting audio threads scheduled in time.
//!
//! - **Linux**: the device thread raises the mix thread and the threads device callbacks run on, by
//!   thread id. It asks for round-robin real-time scheduling, then for a better nice value, and
//!   last for rtkit, on which most desktops rely because they grant neither directly. Checked here
//!   on a machine where all three are refused; the granting paths have not been seen to work yet.
//! - **Windows**: the mix thread joins the "Pro Audio" multimedia class. WASAPI callback threads are
//!   raised by cpal. Not run on this OS yet.
//! - **macOS**: the mix thread gets the time-constraint policy Core Audio's own threads have. Not
//!   run on this OS yet.
//!
//! A refusal is logged once and audio goes on, with a higher risk of dropouts under load. When rtkit
//! cannot be reached, it is asked again later.

use std::time::Duration;

/// The id [`promote`] takes, or zero where threads can only raise themselves. Real-time safe.
pub(crate) fn thread_id() -> i64 {
    #[cfg(target_os = "linux")]
    {
        linux::thread_id()
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Raises the current thread, which works once every `period`.
pub(crate) fn promote_current(period: Duration) {
    #[cfg(target_os = "windows")]
    let result = windows_impl::promote_current(period);
    #[cfg(target_os = "macos")]
    let result = macos::promote_current(period);
    // Elsewhere the device thread does it through `Promoter`.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let result: Result<(), String> = {
        let _ = period;
        Ok(())
    };
    if let Err(error) = result {
        log::warn!("the mix thread runs without real-time priority: {error}");
    }
}

/// Whether anything is left to do for a thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Promotion {
    /// It was raised, has ended, or never will be raised.
    Settled,
    /// Nobody could be asked; worth another attempt after a while.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only Linux asks"))]
    Later,
}

/// Raises other threads of this process.
#[derive(Debug, Default)]
pub(crate) struct Promoter {
    /// The system said no, which holds for every thread.
    #[cfg(target_os = "linux")]
    refused: bool,
    /// The user was told that nobody can be asked.
    #[cfg(target_os = "linux")]
    told: bool,
}

impl Promoter {
    /// Raises the thread with this [`thread_id`]. May block; not for audio threads.
    #[cfg(target_os = "linux")]
    pub fn promote(&mut self, thread: i64) -> Promotion {
        if thread == 0 || self.refused {
            return Promotion::Settled;
        }
        self.settle(thread, linux::promote(thread))
    }

    #[cfg(target_os = "linux")]
    fn settle(&mut self, thread: i64, result: Result<&'static str, linux::Refusal>) -> Promotion {
        match result {
            Ok(how) => log::debug!("audio thread {thread} runs with {how}"),
            Err(linux::Refusal::Gone) => {}
            Err(linux::Refusal::Final(error)) => {
                self.refused = true;
                log::warn!("audio threads run without raised priority: {error}");
            }
            Err(linux::Refusal::NotNow(error)) => {
                if !std::mem::replace(&mut self.told, true) {
                    log::warn!("audio threads run without raised priority for now: {error}");
                }
                return Promotion::Later;
            }
        }
        Promotion::Settled
    }

    /// Raises the thread with this [`thread_id`], which only Linux can.
    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::unused_self, reason = "the same signature everywhere")]
    pub fn promote(&mut self, _thread: i64) -> Promotion {
        Promotion::Settled
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io;

    /// Low within the real-time range, so that the audio server stays above.
    const REALTIME_PRIORITY: i32 = 5;
    /// What PipeWire and PulseAudio ask for as well.
    const NICE: i32 = -11;

    /// Why a thread was not raised.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Refusal {
        /// It has ended in the meantime.
        Gone,
        /// The answer is the same for every thread and at any time.
        Final(String),
        /// Whoever decides could not be asked, or had enough requests for the moment.
        NotNow(String),
    }

    pub fn thread_id() -> i64 {
        // SAFETY: gettid takes no arguments and cannot fail.
        i64::from(unsafe { libc::gettid() })
    }

    /// Returns what was granted.
    pub fn promote(thread: i64) -> Result<&'static str, Refusal> {
        let Ok(id) = libc::pid_t::try_from(thread) else {
            return Err(Refusal::Gone);
        };
        // SAFETY: all-zero is a valid sched_param, a struct of integers.
        let mut parameters: libc::sched_param = unsafe { std::mem::zeroed() };
        parameters.sched_priority = REALTIME_PRIORITY;
        let policy = libc::SCHED_RR | libc::SCHED_RESET_ON_FORK;
        // SAFETY: `parameters` outlives the call, and an id that is gone is only an error.
        if unsafe { libc::sched_setscheduler(id, policy, &parameters) } == 0 {
            return Ok("real-time scheduling");
        }
        let direct = io::Error::last_os_error();
        // SAFETY: plain integers; on Linux PRIO_PROCESS takes a thread id.
        if unsafe { libc::setpriority(libc::PRIO_PROCESS, id as libc::id_t, NICE) } == 0 {
            return Ok("a raised nice value");
        }
        if direct.raw_os_error() == Some(libc::ESRCH) {
            return Err(Refusal::Gone);
        }
        match rtkit(thread) {
            Ok(()) => Ok("a nice value raised by rtkit"),
            Err(error) => {
                let text = format!(
                    "the system refused ({direct}) and rtkit did not help ({error}); installing \
                     rtkit, or an rtprio limit for the user, allows it"
                );
                Err(match error_name(&error) {
                    Some(name) if is_final(name) => Refusal::Final(text),
                    _ => Refusal::NotNow(text),
                })
            }
        }
    }

    fn error_name(error: &zbus::Error) -> Option<&str> {
        match error {
            zbus::Error::MethodError(name, _, _) => Some(name.as_str()),
            _ => None,
        }
    }

    /// Whether an answer from the bus will not change while the application runs: rtkit does not allow
    /// it, or is not installed. Anything else, such as a bus that is not up yet at login or a request
    /// too many, may be different later.
    pub fn is_final(error: &str) -> bool {
        matches!(
            error,
            "org.freedesktop.DBus.Error.AccessDenied"
                | "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.UnknownMethod"
        )
    }

    /// Asks for a nice value rather than real-time scheduling, because the latter obliges the whole
    /// process to accept being killed when a thread runs for 200 ms.
    fn rtkit(thread: i64) -> zbus::Result<()> {
        let bus = zbus::blocking::Connection::system()?;
        bus.call_method(
            Some("org.freedesktop.RealtimeKit1"),
            "/org/freedesktop/RealtimeKit1",
            Some("org.freedesktop.RealtimeKit1"),
            "MakeThreadHighPriority",
            &(thread as u64, NICE),
        )?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::linux::{Refusal, is_final};
    use super::*;

    #[test]
    fn only_a_definite_no_ends_the_attempts() {
        let mut promoter = Promoter::default();
        assert_eq!(promoter.settle(1, Err(Refusal::Gone)), Promotion::Settled);
        let later = promoter.settle(2, Err(Refusal::NotNow("no bus".into())));
        assert_eq!(later, Promotion::Later);
        assert!(!promoter.refused, "other threads are tried");
        promoter.settle(3, Err(Refusal::Final("no".into())));
        assert!(promoter.refused);
        assert!(is_final("org.freedesktop.DBus.Error.AccessDenied"));
        assert!(!is_final("org.freedesktop.DBus.Error.NoReply"));
    }

    #[test]
    fn a_thread_that_has_ended_is_no_refusal() {
        // Beyond the highest id the kernel gives.
        let gone = i64::from(i32::MAX);
        assert_eq!(linux::promote(gone), Err(Refusal::Gone));
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::time::Duration;
    use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
    use windows::core::w;

    pub fn promote_current(_period: Duration) -> Result<(), String> {
        let mut task = 0;
        // SAFETY: the string is static and zero-terminated, and `task` outlives the call. The handle
        // may be dropped: the thread stays in the class until it ends.
        unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) }
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use mach2::kern_return::KERN_SUCCESS;
    use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
    use mach2::thread_policy::{
        THREAD_TIME_CONSTRAINT_POLICY, THREAD_TIME_CONSTRAINT_POLICY_COUNT, thread_policy_set,
        thread_policy_t, thread_time_constraint_policy,
    };
    use std::time::Duration;

    pub fn promote_current(period: Duration) -> Result<(), String> {
        let mut base = mach_timebase_info_data_t { numer: 0, denom: 0 };
        // SAFETY: `base` outlives the call.
        if unsafe { mach_timebase_info(&mut base) } != KERN_SUCCESS || base.numer == 0 {
            return Err("the clock resolution is unknown".into());
        }
        let ticks = |time: Duration| {
            let ticks = time.as_nanos() * u128::from(base.denom) / u128::from(base.numer);
            u32::try_from(ticks).unwrap_or(u32::MAX)
        };
        let mut policy = thread_time_constraint_policy {
            period: ticks(period),
            computation: ticks(period / 4),
            constraint: ticks(period / 2),
            preemptible: 1,
        };
        // SAFETY: the current thread always has a valid port, and `policy` is the struct of
        // THREAD_TIME_CONSTRAINT_POLICY_COUNT integers this flavor expects.
        let result = unsafe {
            thread_policy_set(
                mach2::mach_init::mach_thread_self(),
                THREAD_TIME_CONSTRAINT_POLICY,
                (&raw mut policy) as thread_policy_t,
                THREAD_TIME_CONSTRAINT_POLICY_COUNT,
            )
        };
        if result == KERN_SUCCESS {
            Ok(())
        } else {
            Err(format!("thread_policy_set returned {result}"))
        }
    }
}
