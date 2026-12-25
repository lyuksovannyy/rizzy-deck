//! Running a child process together with everything it starts.
//!
//! Harnesses run shells, servers and other helpers, so stopping only the direct child would leave
//! those behind.
//!
//! - Linux and macOS: the child leads a new process group. Stopping sends `SIGTERM` to the group,
//!   and `SIGKILL` half a second later. A helper that moves to another group or session escapes,
//!   which is what background services do on purpose. The macOS code is the same as on Linux and was
//!   not run on macOS yet.
//! - Windows: the child is created suspended, put into a job object, and resumed, so nothing it
//!   starts can escape. Stopping ends the job. The job also ends when the deck itself dies. Not run
//!   on Windows yet.

use super::text::error_summary;
use crate::chat::CancelToken;
use crate::settings::Timeouts;
use crate::{AiError, TimeoutKind};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often to look whether the child exited, and the most a timeout is late.
const POLL: Duration = Duration::from_millis(50);
/// How long a child may take to stop by itself.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// How long to wait for output after the child exited. A background service it started may keep the
/// pipe open forever.
const DRAIN: Duration = Duration::from_millis(300);
/// The same if the service keeps writing. The child's own output was in the pipe when it exited, and
/// reading that takes no time, so whatever comes this late is not part of the answer.
const DRAIN_MAX: Duration = Duration::from_secs(1);
/// How long a child may linger after its final message.
const LINGER: Duration = Duration::from_secs(3);
/// How much of the error output is kept.
const STDERR_TAIL: usize = 16 * 1024;

pub(crate) struct Program {
    pub path: PathBuf,
    pub args: Vec<OsString>,
    /// The `PATH` for the child.
    pub path_var: Option<OsString>,
    /// More variables, on top of the deck's own.
    pub env: Vec<(&'static str, String)>,
    pub dir: Option<PathBuf>,
    pub stdin: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Exit {
    pub success: bool,
    /// `None` if a signal ended it.
    pub code: Option<i32>,
    /// The meaningful end of the error output.
    pub stderr: String,
}

/// Run a program to its end and hand its output to `on_output` as it arrives.
///
/// `on_output` returns true for the program's final message. After that the program gets a moment to
/// exit; if it does not, it is stopped and the run still counts as successful.
pub(crate) fn run(
    program: Program,
    cancel: &CancelToken,
    timeouts: Timeouts,
    mut on_output: impl FnMut(&[u8]) -> bool,
) -> Result<Exit, AiError> {
    let started = Instant::now();
    let name = program.path.display().to_string();
    let local = |error: std::io::Error| AiError::Local(format!("cannot run {name}: {error}"));

    let mut command = Command::new(&program.path);
    command
        .args(&program.args)
        .env("NO_COLOR", "1")
        .stdin(if program.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = &program.path_var {
        command.env("PATH", path);
    }
    for (name, value) in &program.env {
        command.env(name, value);
    }
    if let Some(dir) = &program.dir {
        command.current_dir(dir);
    }
    let (mut child, tree) = platform::spawn(&mut command).map_err(local)?;
    let tree = Arc::new(tree);
    let mut running = Running {
        tree: tree.clone(),
        done: false,
        child: &mut child,
    };
    {
        // The signal goes out from the cancelling thread; the loop below follows up.
        let tree = tree.clone();
        cancel.on_cancel(move || tree.terminate());
    }

    if let (Some(text), Some(mut stdin)) = (program.stdin, running.child.stdin.take()) {
        spawn_thread("ai-stdin", move || {
            // Fails if the child exits without reading, which its exit code explains better.
            let _ = stdin.write_all(text.as_bytes());
        })?;
    }
    let stderr = Arc::new(Mutex::new(VecDeque::new()));
    // Progress reports go there, so it counts as a sign of life.
    let last_stderr = Arc::new(Mutex::new(started));
    let (stderr_open, stderr_closed) = flume::bounded::<()>(0);
    if let Some(mut pipe) = running.child.stderr.take() {
        let tail = stderr.clone();
        let last_stderr = last_stderr.clone();
        spawn_thread("ai-stderr", move || {
            let _open = stderr_open;
            read_chunks(&mut pipe, |chunk| {
                *last_stderr.lock() = Instant::now();
                let mut tail = tail.lock();
                tail.extend(chunk);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..excess);
                true
            });
        })?;
    }
    let (sender, chunks) = flume::bounded::<Vec<u8>>(64);
    if let Some(mut pipe) = running.child.stdout.take() {
        spawn_thread("ai-stdout", move || {
            read_chunks(&mut pipe, |chunk| sender.send(chunk.to_vec()).is_ok());
        })?;
    }

    let mut last_output = Instant::now();
    let mut exited: Option<Instant> = None;
    let mut finished: Option<Instant> = None;
    let mut output_open = true;
    loop {
        if cancel.is_cancelled() {
            running.stop();
            return Err(AiError::Cancelled);
        }
        if output_open {
            match chunks.recv_timeout(POLL) {
                Ok(chunk) => {
                    last_output = Instant::now();
                    if on_output(&chunk) && finished.is_none() {
                        finished = Some(last_output);
                    }
                }
                Err(flume::RecvTimeoutError::Timeout) => {}
                Err(flume::RecvTimeoutError::Disconnected) => output_open = false,
            }
        } else if exited.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let now = Instant::now();
        if exited.is_none() && tree.has_exited(running.child) {
            exited = Some(now);
        }
        if let Some(exited) = exited {
            // No other limit is needed here, and the total one would turn an answer that is
            // complete into an error.
            if !output_open || now - exited.max(last_output) > DRAIN || now - exited > DRAIN_MAX {
                break;
            }
            continue;
        }
        if let Some(finished) = finished {
            if now - finished > LINGER {
                log::debug!("{name} did not exit after its answer, stopping it");
                running.stop();
                return Ok(Exit {
                    success: true,
                    code: None,
                    stderr: String::new(),
                });
            }
            continue;
        }
        let exceeded = |limit: Option<Duration>, since: Instant| {
            limit.is_some_and(|limit| now.duration_since(since) > limit)
        };
        let timeout = if exceeded(timeouts.total, started) {
            TimeoutKind::Total
        } else if exceeded(timeouts.idle, last_output.max(*last_stderr.lock())) {
            TimeoutKind::Idle
        } else {
            continue;
        };
        running.stop();
        return Err(AiError::Timeout(timeout));
    }

    let status = running.reap().map_err(local)?;
    tree.release();
    // The thread normally ends with the child, unless a background service has the pipe.
    let _ = stderr_closed.recv_timeout(DRAIN);
    let stderr = stderr.lock().iter().copied().collect::<Vec<u8>>();
    Ok(Exit {
        success: status.success(),
        code: status.code(),
        stderr: error_summary(&stderr),
    })
}

/// Stops the child if `run` returns early.
struct Running<'a> {
    child: &'a mut Child,
    tree: Arc<platform::Tree>,
    done: bool,
}

impl Running<'_> {
    fn stop(&mut self) {
        if self.done {
            return;
        }
        self.tree.terminate();
        let deadline = Instant::now() + STOP_GRACE;
        while !self.tree.has_exited(self.child) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Also when the child is gone: its helpers may have ignored the first signal.
        self.tree.kill();
        if let Err(error) = self.reap() {
            log::warn!("cannot wait for a child process: {error}");
        }
    }

    fn reap(&mut self) -> std::io::Result<std::process::ExitStatus> {
        self.done = true;
        self.tree.reap(self.child)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_thread(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), AiError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
        .map(drop)
        .map_err(|error| AiError::Local(format!("cannot start a thread: {error}")))
}

/// Read until the end, an error, or until `on_chunk` returns false.
fn read_chunks(pipe: &mut impl Read, mut on_chunk: impl FnMut(&[u8]) -> bool) {
    let mut buffer = [0; 8 * 1024];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => {
                if !on_chunk(&buffer[..count]) {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(unix)]
mod platform {
    use parking_lot::Mutex;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, ExitStatus};

    /// A process group.
    pub(super) struct Tree {
        /// The group, which has the id of its leader. `None` once the leader was reaped, because
        /// from then on the system may give the id to another process.
        group: Mutex<Option<libc::pid_t>>,
    }

    pub(super) fn spawn(command: &mut Command) -> std::io::Result<(Child, Tree)> {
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
        pub(super) fn terminate(&self) {
            self.signal(libc::SIGTERM);
        }

        /// Stop everything in the group.
        pub(super) fn kill(&self) {
            self.signal(libc::SIGKILL);
        }

        /// Whether the child ended. It stays a zombie, so that its id stays taken.
        pub(super) fn has_exited(&self, child: &Child) -> bool {
            // SAFETY: `siginfo_t` is plain data for which all zeros is a valid value.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            // SAFETY: `info` is valid for writes during the call.
            let result = unsafe { libc::waitid(libc::P_PID, child.id(), &raw mut info, flags) };
            // Without a change, the call succeeds and leaves the zeros.
            result != 0 || info.si_signo != 0
        }

        /// Collect the exit status. Afterwards the group cannot be signalled any more.
        pub(super) fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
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
        pub(super) fn release(&self) {}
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
    pub(super) struct Tree {
        job: OwnedHandle,
    }

    pub(super) fn spawn(command: &mut Command) -> Result<(Child, Tree)> {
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
        pub(super) fn terminate(&self) {
            self.kill();
        }

        /// End every process in the job.
        pub(super) fn kill(&self) {
            // SAFETY: the job handle is valid. Failure means that nothing runs in it.
            unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        }

        pub(super) fn has_exited(&self, child: &mut Child) -> bool {
            !matches!(child.try_wait(), Ok(None))
        }

        pub(super) fn reap(&self, child: &mut Child) -> Result<ExitStatus> {
            child.wait()
        }

        /// Let background services the child left behind go on running when the job is closed.
        pub(super) fn release(&self) {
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
    pub(super) struct Tree;

    pub(super) fn spawn(_: &mut Command) -> std::io::Result<(Child, Tree)> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    impl Tree {
        pub(super) fn terminate(&self) {}
        pub(super) fn kill(&self) {}
        pub(super) fn has_exited(&self, child: &mut Child) -> bool {
            !matches!(child.try_wait(), Ok(None))
        }
        pub(super) fn reap(&self, child: &mut Child) -> std::io::Result<ExitStatus> {
            child.wait()
        }
        pub(super) fn release(&self) {}
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Program {
        Program {
            path: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            path_var: None,
            env: Vec::new(),
            dir: None,
            stdin: None,
        }
    }

    fn limits(idle_ms: u64, total_ms: u64) -> Timeouts {
        let limit = |ms| (ms > 0).then(|| Duration::from_millis(ms));
        Timeouts {
            connect: Duration::ZERO,
            idle: limit(idle_ms),
            total: limit(total_ms),
        }
    }

    /// Run and return the output with the result.
    fn collect(program: Program, timeouts: Timeouts) -> (String, Result<Exit, AiError>) {
        let mut output = Vec::new();
        let result = run(program, &CancelToken::default(), timeouts, |chunk| {
            output.extend_from_slice(chunk);
            false
        });
        (String::from_utf8(output).unwrap(), result)
    }

    /// The process is gone, or a zombie nobody of ours is responsible for.
    fn is_dead(pid: &str) -> bool {
        let stat = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&stat.stdout).trim().to_owned();
        stat.is_empty() || stat.starts_with('Z')
    }

    fn wait_dead(pid: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !is_dead(pid) {
            assert!(Instant::now() < deadline, "{pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn passes_input_output_and_status() {
        let text = "x".repeat(300_000);
        let program = Program {
            stdin: Some(text.clone()),
            ..sh("cat; echo oops >&2; exit 3")
        };
        let (output, exit) = collect(program, limits(0, 0));
        let exit = exit.unwrap();
        assert!(output == text);
        assert_eq!((exit.success, exit.code), (false, Some(3)));
        assert_eq!(exit.stderr, "oops");
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let program = Program {
            path: "/no/such/program".into(),
            ..sh("")
        };
        assert!(matches!(
            collect(program, limits(0, 0)).1,
            Err(AiError::Local(_))
        ));
    }

    #[test]
    fn time_limits() {
        let (_, result) = collect(sh("sleep 30"), limits(150, 0));
        assert_eq!(result.unwrap_err(), AiError::Timeout(TimeoutKind::Idle));
        let chatty = "while true; do echo x; sleep 0.02; done";
        let (_, result) = collect(sh(chatty), limits(5000, 300));
        assert_eq!(result.unwrap_err(), AiError::Timeout(TimeoutKind::Total));
    }

    #[test]
    fn progress_on_the_error_output_is_a_sign_of_life() {
        let script = "for i in 1 2 3 4 5 6 7 8; do echo working >&2; sleep 0.2; done; echo answer";
        let (output, exit) = collect(sh(script), limits(800, 0));
        assert!(exit.unwrap().success);
        assert_eq!(output, "answer\n");
        let (_, result) = collect(sh("echo working >&2; sleep 30"), limits(300, 0));
        assert_eq!(result.unwrap_err(), AiError::Timeout(TimeoutKind::Idle));
    }

    #[test]
    fn cancelling_kills_stubborn_helpers() {
        // The child ignores SIGTERM, and so does the helper it starts.
        let script = "trap '' TERM; (trap '' TERM; while true; do sleep 0.1; done) & echo $!; \
                      while true; do sleep 0.1; done";
        let (pids, helper) = flume::bounded(1);
        let chat = crate::ChatHandle::spawn("test", true, move |_, cancel| {
            let result = run(sh(script), cancel, limits(0, 0), |chunk| {
                let _ = pids.try_send(String::from_utf8_lossy(chunk).into_owned());
                false
            });
            Err(result.unwrap_err())
        })
        .unwrap();
        let helper = helper.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!is_dead(&helper));
        let start = Instant::now();
        chat.cancel();
        assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
        assert!(start.elapsed() < Duration::from_millis(100));
        wait_dead(&helper);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn background_services_do_not_block_the_end() {
        let start = Instant::now();
        // The service keeps both pipes open and outlives the child.
        let (output, exit) = collect(sh("sleep 20 & echo $!"), limits(0, 0));
        assert!(exit.unwrap().success);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!is_dead(&output));
        std::process::Command::new("kill")
            .arg(output.trim())
            .status()
            .unwrap();
    }

    #[test]
    fn a_background_service_that_keeps_writing_does_not_either() {
        let start = Instant::now();
        // It ends by itself with the first write after the pipe is closed.
        let script = "(while echo tick; do sleep 0.05; done) & echo hi; exit 0";
        let (output, exit) = collect(sh(script), limits(2000, 2000));
        assert!(exit.unwrap().success);
        assert!(output.contains("hi"), "{output}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_child_that_lingers_after_its_answer_is_stopped() {
        let start = Instant::now();
        let mut pid = String::new();
        let exit = run(
            sh("echo $$; sleep 30"),
            &CancelToken::default(),
            limits(0, 0),
            |chunk| {
                pid.push_str(&String::from_utf8_lossy(chunk));
                true
            },
        );
        assert!(exit.unwrap().success);
        assert!(start.elapsed() < Duration::from_secs(10));
        wait_dead(&pid);
    }
}
