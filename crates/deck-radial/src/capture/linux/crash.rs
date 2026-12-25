//! Lets go of the mice when the process crashes.
//!
//! The kernel ends a grab when the process ends, but after a crash it writes the core dump first.
//! That takes about a second for each gigabyte of memory, and the threads that could let go are
//! gone by then. So the files that are grabbed are in a list that a signal handler may read, and the
//! handler ends the grabs before it leaves the signal to whoever would have had it.

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Once, OnceLock};

/// What a crash ends with. `SIGQUIT` is one as long as the app does not handle it.
const CRASHES: [libc::c_int; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
    libc::SIGQUIT,
];
const NONE: RawFd = -1;

/// More mice than anybody has. One too many is only not in the list.
static GRABBED: [AtomicI32; 32] = [const { AtomicI32::new(NONE) }; 32];

/// The handlers that were there before ours, for each of [`CRASHES`] that has one of ours.
static BEFORE: OnceLock<[Option<libc::sigaction>; CRASHES.len()]> = OnceLock::new();

/// A file whose grab a crash ends. It leaves the list when this is dropped, which has to be before
/// the file is closed.
pub struct Listed(Option<&'static AtomicI32>);

impl Listed {
    pub fn add(file: RawFd) -> Self {
        install();
        let free = |slot: &&AtomicI32| {
            slot.compare_exchange(NONE, file, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        Self(GRABBED.iter().find(free))
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        if let Some(slot) = self.0 {
            slot.store(NONE, Ordering::SeqCst);
        }
    }
}

/// Adds the handlers, once.
fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Known before the first handler that needs them is there.
        let before = BEFORE.get_or_init(|| CRASHES.map(before));
        for (signal, before) in CRASHES.into_iter().zip(before) {
            if before.is_none() {
                continue;
            }
            // SAFETY: an all-zero sigaction is valid, and the call only reads it. The handler has
            // the signature that `SA_SIGINFO` asks for.
            unsafe {
                let mut ours: libc::sigaction = std::mem::zeroed();
                ours.sa_sigaction = on_crash as *const () as usize;
                // On the stack of its own that Rust gives each thread: the usual one may be full.
                ours.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigaction(signal, &raw const ours, std::ptr::null_mut());
            }
        }
    });
}

/// The handler of a signal, unless it has to stay.
fn before(signal: libc::c_int) -> Option<libc::sigaction> {
    // SAFETY: an all-zero sigaction is valid, and the call only writes the current one into it.
    let before = unsafe {
        let mut before: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(signal, std::ptr::null(), &raw mut before) != 0 {
            return None;
        }
        before
    };
    // One that is ignored or handled is no crash but a reason to quit in order, which
    // `watch_signals` is for.
    (signal != libc::SIGQUIT || before.sa_sigaction == libc::SIG_DFL).then_some(before)
}

/// Only makes calls that a signal handler may.
extern "C" fn on_crash(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    for slot in &GRABBED {
        let file = slot.load(Ordering::SeqCst);
        if file != NONE {
            let_go(file);
        }
    }
    let index = CRASHES.iter().position(|it| *it == signal);
    let before = index.and_then(|index| BEFORE.get()?[index].as_ref());
    let Some(before) = before else {
        return;
    };
    // SAFETY: the action is one that the kernel gave us, and the kernel passes a valid `info`.
    unsafe {
        libc::sigaction(signal, before, std::ptr::null_mut());
        // A fault happens again on return, now with the handler from before. A signal that was sent
        // does not, so it is sent again; it arrives on return.
        if info.is_null() || (*info).si_code <= 0 {
            libc::raise(signal);
        }
    }
}

fn let_go(file: RawFd) {
    #[cfg(not(test))]
    // SAFETY: a plain system call that takes numbers. Should the file have been closed in this very
    // moment, it fails.
    unsafe {
        libc::ioctl(file, super::hardware::EVIOCGRAB as _, 0 as libc::c_ulong);
    }
    // The tests have a pipe in place of a mouse.
    #[cfg(test)]
    // SAFETY: writes one byte that is there.
    unsafe {
        libc::write(file, c"x".as_ptr().cast(), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    const CHILD: &str = "DECK_RADIAL_TEST_CRASH";

    /// Runs in a process of its own, as it does not survive.
    #[test]
    fn a_crash_lets_go_and_stays_a_crash() {
        if let Ok(how) = std::env::var(CHILD) {
            // SAFETY: plain numbers. No dump of this process, and no ignored signal from a shell
            // that runs the tests in the background.
            unsafe {
                libc::prctl(libc::PR_SET_DUMPABLE, 0);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            }
            let _listed = Listed::add(std::io::stderr().as_raw_fd());
            drop(Listed::add(1_000_000));
            match how.as_str() {
                "abort" => std::process::abort(),
                // SAFETY: ends the process, which is the point.
                "quit" => unsafe { libc::raise(libc::SIGQUIT) },
                // SAFETY: as above. The address belongs to nobody.
                _ => unsafe {
                    std::ptr::without_provenance_mut::<u8>(8).write_volatile(1);
                    0
                },
            };
            unreachable!("it survived");
        }
        for (how, signal) in [
            ("abort", libc::SIGABRT),
            ("quit", libc::SIGQUIT),
            ("fault", libc::SIGSEGV),
        ] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture"])
                .arg("capture::linux::crash::tests::a_crash_lets_go_and_stays_a_crash")
                .env(CHILD, how)
                .output()
                .unwrap();
            assert_eq!(output.status.signal(), Some(signal), "{how}");
            let written = String::from_utf8_lossy(&output.stderr);
            assert_eq!(written.trim_end(), "x", "{how}");
        }
    }
}
