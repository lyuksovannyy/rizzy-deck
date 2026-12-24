//! Finding ffmpeg and running it.
//!
//! # How media gets to ffmpeg
//!
//! An encoder needs one stream of pictures and several of sound at the same time, and a child
//! process has only one standard input. The usual ways to get more pipes all have a catch:
//!
//! - **Extra file descriptors** (`pipe:3`) work on Linux and macOS. On Windows a child inherits
//!   handles, not descriptors, and ffmpeg's C runtime only learns of them through an undocumented
//!   field of the start-up information.
//! - **Named pipes** need separate code for `mkfifo` and `CreateNamedPipe`, and leave files behind.
//! - **Loopback sockets** work everywhere, but any program on the computer can connect first, and
//!   security software likes to ask about them.
//!
//! With all of them ffmpeg opens its inputs one after the other and waits for data on each, which
//! deadlocks a feeder that does not expect it, and raw streams carry no timestamps, so a dropped
//! frame would shift everything after it.
//!
//! So there is just the standard input, and what goes through it is an ordinary Matroska stream of
//! uncompressed NV12 video and PCM sound that we write ourselves (`mkv.rs`; the overhead is 47 bytes
//! per frame). That is the same few lines on every OS, needs nothing but `std::process`, and every
//! frame and run of samples has its time in microseconds, so gaps stay gaps. And if rizzy-deck
//! crashes, the pipe closes, which ffmpeg takes for the end of the stream: it finishes the file
//! properly.

use crate::error::RecorderError;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// A working ffmpeg program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ffmpeg {
    path: Arc<Path>,
    version: Arc<str>,
}

/// What a finished program printed.
#[derive(Debug, Clone)]
pub(crate) struct Finished {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    /// The last lines of its messages that say something.
    pub fn message(&self) -> String {
        last_words(self.stderr.lines())
    }
}

/// The end of ffmpeg's messages in one line.
pub(crate) fn last_words<'a>(lines: impl DoubleEndedIterator<Item = &'a str>) -> String {
    let noise = ["SvtMalloc", "Svt[info]", "Conversion failed", "Exiting"];
    let mut found: Vec<&str> = lines
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !noise.iter().any(|n| line.starts_with(n)))
        .take(3)
        .collect();
    found.reverse();
    match found.is_empty() {
        true => "no error message".to_owned(),
        false => found.join("; ").chars().take(400).collect(),
    }
}

impl Ffmpeg {
    /// Uses the program at `path` if given, or else looks for `ffmpeg` in the `PATH`, beside this
    /// program, and where package managers put it.
    pub fn locate(path: Option<&Path>) -> Result<Self, RecorderError> {
        if let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) {
            return Self::check(path).ok_or_else(|| {
                let RecorderError::FfmpegMissing { hint } = RecorderError::ffmpeg_missing() else {
                    return RecorderError::ffmpeg_missing();
                };
                RecorderError::FfmpegMissing {
                    hint: format!("{} does not work. {hint}", path.display()),
                }
            });
        }
        let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.to_owned()));
        // Programs started from the macOS Finder do not get the PATH of the shell.
        let usual: &[&str] = if cfg!(target_os = "macos") {
            &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
        } else {
            &[]
        };
        std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .chain(beside)
            .chain(usual.iter().map(PathBuf::from))
            .map(|dir| dir.join(&name))
            .filter(|path| path.is_file())
            .find_map(|path| Self::check(&path))
            .ok_or_else(RecorderError::ffmpeg_missing)
    }

    fn check(path: &Path) -> Option<Self> {
        let output = run(
            command(path).args(["-hide_banner", "-version"]),
            &[],
            Duration::from_secs(10),
        )
        .inspect_err(|error| log::warn!("{} does not run: {error}", path.display()))
        .ok()?;
        let version = output.stdout.strip_prefix("ffmpeg version ")?;
        let version = version.split_whitespace().next()?;
        output.ok.then(|| Self {
            path: path.into(),
            version: version.into(),
        })
    }

    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What it calls its version, such as `8.0.1` or `n9.1`.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// A command that asks no questions and prints only errors.
    pub(crate) fn command(&self) -> Command {
        let mut command = command(&self.path);
        command.args(["-hide_banner", "-loglevel", "error", "-y"]);
        command
    }

    /// Runs it to the end.
    pub(crate) fn run<S: AsRef<OsStr>>(
        &self,
        what: &str,
        args: impl IntoIterator<Item = S>,
        input: &[u8],
        limit: Duration,
    ) -> Result<Finished, RecorderError> {
        let output = run(self.command().args(args), input, limit)
            .map_err(RecorderError::io(format!("{what}: ffmpeg")))?;
        if output.ok {
            Ok(output)
        } else {
            Err(RecorderError::Ffmpeg {
                what: what.to_owned(),
                message: output.message(),
            })
        }
    }
}

/// A command that opens no console window, and that a Ctrl+C in the terminal of the parent does not
/// reach: the parent decides when a recording ends.
fn command(path: &Path) -> Command {
    #[cfg_attr(not(any(unix, windows)), expect(unused_mut))]
    let mut command = Command::new(path);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    command
}

/// Waits for a program to end, at most until `limit`, and kills it then. Returns whether it ended
/// well.
pub(crate) fn wait(child: &mut Child, limit: Duration) -> std::io::Result<bool> {
    let end = Instant::now() + limit;
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if Instant::now() >= end {
            child.kill()?;
            child.wait()?;
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

fn run(command: &mut Command, input: &[u8], limit: Duration) -> std::io::Result<Finished> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    thread::scope(|scope| {
        scope.spawn(move || {
            // It may stop reading early, for example because of an error it is about to report.
            let _ = stdin.map(|mut stdin| stdin.write_all(input));
        });
        let read = |pipe: Option<Box<dyn Read + Send>>| {
            scope.spawn(move || {
                let mut text = Vec::new();
                let _ = pipe.map(|mut pipe| pipe.read_to_end(&mut text));
                String::from_utf8_lossy(&text).into_owned()
            })
        };
        let stdout = read(stdout.map(|pipe| Box::new(pipe) as _));
        let stderr = read(stderr.map(|pipe| Box::new(pipe) as _));
        let ok = wait(&mut child, limit);
        let text = |thread: thread::ScopedJoinHandle<'_, String>| thread.join().unwrap_or_default();
        let (stdout, stderr) = (text(stdout), text(stderr));
        Ok(Finished {
            ok: ok?,
            stdout,
            stderr,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_path_says_how_to_get_it() {
        let error = Ffmpeg::locate(Some(Path::new("/nonexistent/ffmpeg"))).unwrap_err();
        assert!(matches!(error, RecorderError::FfmpegMissing { .. }));
        let text = error.to_string();
        assert!(
            text.contains("/nonexistent/ffmpeg") && text.contains("Install"),
            "{text}"
        );
    }

    #[test]
    fn messages_are_short() {
        let text = "SvtMalloc[info]: x\n[a] real\n\nConversion failed!\n";
        assert_eq!(last_words(text.lines()), "[a] real");
        assert_eq!(last_words("".lines()), "no error message");
    }
}
