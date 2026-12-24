//! A child process together with everything it starts.
//!
//! What is called `ffmpeg` may be a shell script or a shim of a package manager that runs the real
//! program as a child of its own. Killing only the shim would leave the capture running.

use crate::stream::StopSignal;
use parking_lot::Mutex;
use std::io;
use std::process::{Child, ChildStderr, ChildStdout, Command};
use std::time::{Duration, Instant};

/// A running process tree. Dropping it ends the whole tree.
pub(crate) struct ProcessTree {
    /// `None` once the end of the process has been collected.
    running: Mutex<Option<os::Tree>>,
}

impl ProcessTree {
    /// Starts `command` and hands out the pipes it was configured with.
    pub(crate) fn spawn(
        command: &mut Command,
    ) -> io::Result<(Self, Option<ChildStdout>, Option<ChildStderr>)> {
        os::prepare(command);
        let mut child = command.spawn()?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let tree = Self {
            running: Mutex::new(Some(os::Tree::new(child))),
        };
        Ok((tree, stdout, stderr))
    }

    /// Kills the tree without waiting for its end. Does nothing once [`Self::finish`] is through.
    pub(crate) fn kill(&self) {
        if let Some(tree) = &mut *self.running.lock() {
            tree.kill();
        }
    }

    /// Lets the process exit by itself for a moment, unless it is time to stop, then ends what is
    /// left of the tree and collects the process.
    pub(crate) fn finish(&self, stop: &StopSignal) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while self
            .running
            .lock()
            .as_mut()
            .is_some_and(|tree| !tree.has_exited())
            && Instant::now() < deadline
            && !stop.wait(Duration::from_millis(10))
        {}
        self.end();
    }

    fn end(&self) {
        // Not under the lock: a process stuck in a driver takes its time, and `kill` is called by
        // the thread that drops the stream.
        let tree = self.running.lock().take();
        if let Some(mut tree) = tree {
            tree.kill();
            tree.collect();
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(unix)]
mod os {
    use super::{Child, Command};
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
    use std::os::unix::process::CommandExt;

    /// The process leads a group of its own, which its children belong to.
    pub(super) struct Tree(Child);

    pub(super) fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    impl Tree {
        pub(super) fn new(child: Child) -> Self {
            Self(child)
        }

        /// The process id is also that of the group. Nobody else can get the number before
        /// `collect` is called, even if the process has exited.
        fn pid(&self) -> Option<Pid> {
            i32::try_from(self.0.id()).ok().and_then(Pid::from_raw)
        }

        /// Looks without collecting the process, so that its number stays taken.
        pub(super) fn has_exited(&mut self) -> bool {
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            self.pid()
                .is_none_or(|pid| !matches!(waitid(WaitId::Pid(pid), options), Ok(None)))
        }

        pub(super) fn kill(&mut self) {
            if let Some(pid) = self.pid()
                && let Err(error) = kill_process_group(pid, Signal::KILL)
            {
                // macOS refuses when there is nothing left but the exited process itself.
                log::debug!("cannot kill the process group {pid:?}: {error}");
                let _ = self.0.kill();
            }
        }

        pub(super) fn collect(mut self) {
            let _ = self.0.wait();
        }
    }
}

#[cfg(windows)]
mod os {
    use super::{Child, Command};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows::core::PCWSTR;

    /// The process is in a job, which its children belong to and which ends with its handle, also
    /// when this program crashes.
    pub(super) struct Tree {
        child: Child,
        job: Option<OwnedHandle>,
    }

    pub(super) fn prepare(command: &mut Command) {
        // No console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    /// Puts the process into a new job. A child it started before this is not in the job, but the
    /// process has hardly been loaded by now, and such a child would end at the closed pipe.
    fn job_for(child: &Child) -> windows::core::Result<OwnedHandle> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the new handle belongs to us alone, the limits are the struct that goes with
        // this class of information, with its size, and the process handle is valid as long as
        // `child`.
        unsafe {
            let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, PCWSTR::null())?.0);
            let handle = HANDLE(job.as_raw_handle());
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(handle, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }

    impl Tree {
        pub(super) fn new(child: Child) -> Self {
            let job = job_for(&child)
                .inspect_err(|error| log::warn!("no job object for a child process: {error}"))
                .ok();
            Self { child, job }
        }

        pub(super) fn has_exited(&mut self) -> bool {
            !matches!(self.child.try_wait(), Ok(None))
        }

        pub(super) fn kill(&mut self) {
            if let Some(job) = &self.job {
                // SAFETY: a valid handle of a job of ours.
                let _ = unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1) };
            }
            let _ = self.child.kill();
        }

        pub(super) fn collect(mut self) {
            let _ = self.child.wait();
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod os {
    use super::{Child, Command};

    pub(super) struct Tree(Child);

    pub(super) fn prepare(_: &mut Command) {}

    impl Tree {
        pub(super) fn new(child: Child) -> Self {
            Self(child)
        }

        pub(super) fn has_exited(&mut self) -> bool {
            !matches!(self.0.try_wait(), Ok(None))
        }

        pub(super) fn kill(&mut self) {
            let _ = self.0.kill();
        }

        pub(super) fn collect(mut self) {
            let _ = self.0.wait();
        }
    }
}
