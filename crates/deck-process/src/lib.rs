//! Running a child process together with everything it starts.
//!
//! Command line tools run shells, servers and other helpers, and what is called `ffmpeg` may be a
//! script of a package manager that runs the real program. Stopping only the direct child would
//! leave those behind. [`spawn`] starts a child and gives the [`Tree`] it belongs to.
//!
//! - Linux and macOS: the child leads a new process group, which gets the signals. A helper that
//!   moves to another group or session escapes, which is what background services do on purpose. The
//!   macOS code is the same as on Linux and was not run on macOS yet.
//! - Windows: the child is created suspended, put into a job object, and resumed, so nothing it
//!   starts can escape. The job also ends when the deck itself dies. Not run on Windows yet.
//! - Elsewhere [`spawn`] fails with [`std::io::ErrorKind::Unsupported`].
//!
//! ```no_run
//! let mut command = std::process::Command::new("ffmpeg");
//! let (mut child, tree) = deck_process::spawn(&mut command)?;
//! tree.terminate();
//! tree.kill();
//! tree.reap(&mut child)?;
//! # Ok::<(), std::io::Error>(())
//! ```

use std::io;
use std::process::{Child, Command, ExitStatus};

/// A child and everything it started. Dropping it stops nothing on Unix and everything on Windows,
/// so end it with [`Self::kill`] or [`Self::release`].
pub struct Tree(platform::Tree);

/// Starts `command` as the root of a new tree.
pub fn spawn(command: &mut Command) -> io::Result<(Child, Tree)> {
    let (child, tree) = platform::spawn(command)?;
    Ok((child, Tree(tree)))
}

impl Tree {
    /// Asks everything in the tree to stop. Windows has no polite way for programs without a window,
    /// so there this is [`Self::kill`].
    pub fn terminate(&self) {
        self.0.terminate();
    }

    /// Stops everything in the tree, without waiting for it.
    pub fn kill(&self) {
        self.0.kill();
    }

    /// Whether the child, which is the one that [`spawn`] gave with this tree, ended. It is not
    /// collected, so that the rest of the tree can still be stopped.
    pub fn has_exited(&self, child: &mut Child) -> bool {
        self.0.has_exited(child)
    }

    /// Waits for the child and collects it. Afterwards nothing of the tree can be stopped any more on
    /// Unix, because its id may belong to somebody else.
    pub fn reap(&self, child: &mut Child) -> io::Result<ExitStatus> {
        self.0.reap(child)
    }

    /// Lets the background services that the child left behind go on running.
    pub fn release(&self) {
        self.0.release();
    }
}

#[cfg(unix)]
mod platform {
    use parking_lot::Mutex;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};

    /// A process group.
    pub struct Tree {
        /// The group, which has the id of its leader. `None` once the leader was reaped, because
        /// from then on the system may give the id to another process.
        group: Mutex<Option<libc::pid_t>>,
    }

    pub fn spawn(command: &mut Command) -> std::io::Result<(Child, Tree)> {
        let child = command.process_group(0).spawn()?;
        let group = Mutex::new(libc::pid_t::try_from(child.id()).ok());
        Ok((child, Tree { group }))
    }

    impl Tree {
        fn signal(&self, signal: libc::c_int) {
            if let Some(group) = *self.group.lock() {
                // SAFETY: `killpg` takes no pointers. The leader was not reaped yet, so the id still
                // belongs to our child's group. Failure means that nobody is left in it.
                unsafe { libc::killpg(group, signal) };
            }
        }

        /// Ask everything in the group to stop.
        pub fn terminate(&self) {
            self.signal(libc::SIGTERM);
        }

        /// Stop everything in the group.
        pub fn kill(&self) {
            self.signal(libc::SIGKILL);
        }

        /// Whether the child ended. It stays a zombie, so that its id stays taken.
        pub fn has_exited(&self, child: &mut Child) -> bool {
            // SAFETY: `siginfo_t` is plain data for which all zeros is a valid value.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            // SAFETY: `info` is valid for writes during the call.
            let result = unsafe { libc::waitid(libc::P_PID, child.id(), &raw mut info, flags) };
            // Without a change, the call succeeds and leaves the zeros.
            result != 0 || info.si_signo != 0
        }

        /// Collect the exit status. Afterwards the group cannot be signalled any more.
        pub fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
            if !self.has_exited(child) {
                // Wait without the lock, or a cancellation could not get through.
                // SAFETY: as in `has_exited`.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let flags = libc::WEXITED | libc::WNOWAIT;
                // SAFETY: as in `has_exited`. An error is found again by `wait`.
                unsafe { libc::waitid(libc::P_PID, child.id(), &raw mut info, flags) };
            }
            let mut group = self.group.lock();
            *group = None;
            child.wait()
        }

        /// Background services the child left behind go on running.
        pub fn release(&self) {}
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{Error, Result};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    /// A job object.
    pub struct Tree {
        job: OwnedHandle,
    }

    pub fn spawn(command: &mut Command) -> Result<(Child, Tree)> {
        let tree = Tree::new()?;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let started = tree.assign(&child).and_then(|()| resume(child.id()));
        if let Err(error) = started {
            // It never ran, so there is nothing else to stop.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok((child, tree))
    }

    fn check(result: windows_sys::core::BOOL) -> Result<()> {
        if result == 0 {
            Err(Error::last_os_error())
        } else {
            Ok(())
        }
    }

    impl Tree {
        fn new() -> Result<Self> {
            // SAFETY: both arguments may be null: default security and no name.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(Error::last_os_error());
            }
            // SAFETY: the handle is valid, and nobody else owns it.
            let job = unsafe { OwnedHandle::from_raw_handle(job) };
            let tree = Self { job };
            tree.limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            Ok(tree)
        }

        fn limit(&self, flags: u32) -> Result<()> {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: the pointer and size describe `limits`, the type this class expects.
            check(unsafe {
                SetInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                )
            })
        }

        fn assign(&self, child: &Child) -> Result<()> {
            // SAFETY: both handles are valid, `child` keeps its own open.
            check(unsafe {
                AssignProcessToJobObject(self.job.as_raw_handle(), child.as_raw_handle())
            })
        }

        /// Windows has no polite signal for programs without a window.
        pub fn terminate(&self) {
            self.kill();
        }

        /// End every process in the job.
        pub fn kill(&self) {
            // SAFETY: the job handle is valid. Failure means that nothing runs in it.
            unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        }

        pub fn has_exited(&self, child: &mut Child) -> bool {
            !matches!(child.try_wait(), Ok(None))
        }

        pub fn reap(&self, child: &mut Child) -> Result<ExitStatus> {
            child.wait()
        }

        /// Let background services the child left behind go on running when the job is closed.
        pub fn release(&self) {
            if let Err(error) = self.limit(0) {
                log::debug!("cannot release a job object: {error}");
            }
        }
    }

    /// Let a process created with `CREATE_SUSPENDED` run. The standard library does not give out the
    /// thread handle, so the thread is looked up.
    fn resume(process: u32) -> Result<()> {
        // SAFETY: no pointers are involved.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error());
        }
        // SAFETY: the handle is valid, and nobody else owns it.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut resumed = false;
        // SAFETY: the snapshot is valid, and `entry` is writable and knows its size.
        let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &raw mut entry) };
        while more != 0 {
            if entry.th32OwnerProcessID == process {
                // SAFETY: no pointers are involved.
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if thread.is_null() {
                    return Err(Error::last_os_error());
                }
                // SAFETY: the handle is valid, and nobody else owns it.
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                // SAFETY: the handle is valid and has the right to resume.
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(Error::last_os_error());
                }
                resumed = true;
            }
            // SAFETY: as for `Thread32First`.
            more = unsafe { Thread32Next(snapshot.as_raw_handle(), &raw mut entry) };
        }
        if resumed {
            Ok(())
        } else {
            Err(Error::other("the new process has no thread"))
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use std::process::{Child, Command, ExitStatus};

    /// No way to reach helpers here: only the child itself could be stopped.
    pub struct Tree;

    pub fn spawn(_: &mut Command) -> std::io::Result<(Child, Tree)> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    impl Tree {
        pub fn terminate(&self) {}
        pub fn kill(&self) {}
        pub fn has_exited(&self, child: &mut Child) -> bool {
            !matches!(child.try_wait(), Ok(None))
        }
        pub fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
            child.wait()
        }
        pub fn release(&self) {}
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    /// A shell with a helper that ignores the polite signal, and the id of the helper.
    fn shell_with_helper(end: &str) -> (Child, Tree, libc::pid_t) {
        let mut command = Command::new("/bin/sh");
        let script = format!("(trap '' TERM; echo ready >&2; sleep 60) & echo $!; {end}");
        command.args(["-c", &script]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut child, tree) = spawn(&mut command).unwrap();
        let mut line = String::new();
        let stdout = child.stdout.take().unwrap();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let mut ready = String::new();
        let stderr = child.stderr.take().unwrap();
        BufReader::new(stderr).read_line(&mut ready).unwrap();
        (child, tree, line.trim().parse().unwrap())
    }

    fn runs(id: libc::pid_t) -> bool {
        // A zombie has nobody of ours to collect it, and does not count.
        let state = Command::new("ps")
            .args(["-o", "stat=", "-p", &id.to_string()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    }

    fn soon(what: &str, mut is_so: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !is_so() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn helpers_are_stopped_with_the_child() {
        let (mut child, tree, helper) = shell_with_helper("wait");
        assert!(!tree.has_exited(&mut child) && runs(helper));
        tree.terminate();
        soon("the child ends", || tree.has_exited(&mut child));
        assert!(runs(helper), "it ignores the signal");
        tree.kill();
        assert!(!tree.reap(&mut child).unwrap().success());
        soon("the helper ends", || !runs(helper));
    }

    #[test]
    fn helpers_can_be_reached_after_the_child_ended() {
        let (mut child, tree, helper) = shell_with_helper("exit 3");
        soon("the child ends", || tree.has_exited(&mut child));
        assert!(runs(helper));
        tree.kill();
        soon("the helper ends", || !runs(helper));
        assert_eq!(tree.reap(&mut child).unwrap().code(), Some(3));
        // Its id may be taken by now, so this does nothing.
        tree.kill();
        assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(3));
    }

    #[test]
    fn what_cannot_be_started_is_an_error() {
        let result = spawn(&mut Command::new("/nowhere/at/all"));
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::NotFound);
    }
}
