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
//! A refusal is logged once and audio goes on, with a higher risk of dropouts under load.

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

/// Raises other threads of this process.
#[derive(Debug, Default)]
pub(crate) struct Promoter {
    #[cfg(target_os = "linux")]
    refused: bool,
}

impl Promoter {
    /// Raises the thread with this [`thread_id`]. May block; not for audio threads.
    #[cfg(target_os = "linux")]
    pub fn promote(&mut self, thread: i64) {
        // What was refused once is refused for all threads alike.
        if thread == 0 || self.refused {
            return;
        }
        match linux::promote(thread) {
            Ok(how) => log::debug!("audio thread {thread} runs with {how}"),
            Err(error) => {
                self.refused = true;
                log::warn!("audio threads run without raised priority: {error}");
            }
        }
    }

    /// Raises the thread with this [`thread_id`], which only Linux can.
    #[cfg(not(target_os = "linux"))]
    #[allow(clippy::unused_self, reason = "the same signature everywhere")]
    pub fn promote(&mut self, _thread: i64) {}
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io;

    /// Low within the real-time range, so that the audio server stays above.
    const REALTIME_PRIORITY: i32 = 5;
    /// What PipeWire and PulseAudio ask for as well.
    const NICE: i32 = -11;

    pub fn thread_id() -> i64 {
        // SAFETY: gettid takes no arguments and cannot fail.
        i64::from(unsafe { libc::gettid() })
    }

    /// Returns what was granted.
    pub fn promote(thread: i64) -> Result<&'static str, String> {
        let id = libc::pid_t::try_from(thread).map_err(|error| error.to_string())?;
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
        match rtkit(thread) {
            Ok(()) => Ok("a nice value raised by rtkit"),
            Err(error) => Err(format!(
                "the system refused ({direct}) and rtkit did not help ({error}); installing rtkit, \
                 or an rtprio limit for the user, allows it"
            )),
        }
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
