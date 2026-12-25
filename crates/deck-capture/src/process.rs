//! A child process together with everything it starts.
//!
//! What is called `ffmpeg` may be a shell script or a shim of a package manager that runs the real
//! program as a child of its own. Killing only the shim would leave the capture running.

use crate::stream::StopSignal;
use deck_process::Tree;
use parking_lot::Mutex;
use std::io;
use std::process::{Child, ChildStderr, ChildStdout, Command};
use std::time::{Duration, Instant};

/// A running process tree. Dropping it ends the whole tree.
pub(crate) struct ProcessTree {
    /// `None` once the end of the process has been collected.
    running: Mutex<Option<(Child, Tree)>>,
}

impl ProcessTree {
    /// Starts `command` and hands out the pipes it was configured with.
    pub(crate) fn spawn(
        command: &mut Command,
    ) -> io::Result<(Self, Option<ChildStdout>, Option<ChildStderr>)> {
        let (mut child, tree) = deck_process::spawn(command)?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let tree = Self {
            running: Mutex::new(Some((child, tree))),
        };
        Ok((tree, stdout, stderr))
    }

    /// Kills the tree without waiting for its end. Does nothing once [`Self::finish`] is through.
    pub(crate) fn kill(&self) {
        if let Some((_, tree)) = &*self.running.lock() {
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
            .is_some_and(|(child, tree)| !tree.has_exited(child))
            && Instant::now() < deadline
            && !stop.wait(Duration::from_millis(10))
        {}
        self.end();
    }

    fn end(&self) {
        // Not under the lock: a process stuck in a driver takes its time, and `kill` is called by
        // the thread that drops the stream.
        let running = self.running.lock().take();
        if let Some((mut child, tree)) = running {
            tree.kill();
            if let Err(error) = tree.reap(&mut child) {
                log::warn!("cannot wait for a child process: {error}");
            }
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.end();
    }
}
