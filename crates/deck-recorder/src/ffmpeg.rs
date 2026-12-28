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

use crate::error::{RecorderError, ffmpeg_install_hint};
use deck_core::executables;
use deck_core::platform::Platform;
use deck_process::Tree;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::Path;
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

/// The files that a command is told of, as [`without_names`] takes them.
pub(crate) fn names_in(command: &Command) -> Vec<String> {
    let args = command.get_args().map(OsStr::to_string_lossy);
    let names = args.filter_map(|arg| arg.strip_prefix("file:").map(str::to_owned));
    let mut names: Vec<String> = names.filter(|name| !name.is_empty()).collect();
    names.sort_unstable_by_key(|name| std::cmp::Reverse(name.len()));
    names.dedup();
    names
}

/// What ffmpeg says, without the names of its files: they are nobody's business in a log, and beside the point for
/// somebody who has just opened one.
pub(crate) fn without_names(text: &str, names: &[String]) -> String {
    let mut text = text.to_owned();
    for name in names {
        for kind in ["input file ", "output file ", ""] {
            for start in ["file:", ""] {
                text = text.replace(&format!("{kind}{start}{name}"), "the file");
            }
        }
    }
    text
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
    /// Uses the program at `path` if given, or else looks for `ffmpeg` in the `PATH`, where
    /// package managers put it, and beside this program. One older than 5.1 is only an answer if there is
    /// no other, and then a [`RecorderError::FfmpegTooOld`].
    pub fn locate(path: Option<&Path>) -> Result<Self, RecorderError> {
        if let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) {
            return Self::check(path).unwrap_or_else(|| {
                let RecorderError::FfmpegMissing { hint } = RecorderError::ffmpeg_missing() else {
                    return Err(RecorderError::ffmpeg_missing());
                };
                Err(RecorderError::FfmpegMissing {
                    hint: format!("{} does not work. {hint}", path.display()),
                })
            });
        }
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.to_owned()));
        let mut directories = executables::directories();
        directories.extend(beside);
        let mut too_old = None;
        let found = executables::all_in("ffmpeg", &directories)
            .filter_map(|path| Self::check(&path))
            .find_map(|checked| match checked {
                Ok(ffmpeg) => Some(ffmpeg),
                Err(error) => {
                    too_old.get_or_insert(error);
                    None
                }
            });
        found.ok_or_else(|| too_old.unwrap_or_else(RecorderError::ffmpeg_missing))
    }

    /// `None` if there is no ffmpeg at `path` that runs.
    fn check(path: &Path) -> Option<Result<Self, RecorderError>> {
        let output = run(
            command(path).args(["-hide_banner", "-version"]),
            &[],
            Duration::from_secs(10),
            |_| {},
        )
        .inspect_err(|error| log::warn!("{} does not run: {error}", path.display()))
        .ok()?;
        let version = output.stdout.strip_prefix("ffmpeg version ")?;
        let version = version.split_whitespace().next()?;
        if !output.ok {
            return None;
        }
        if is_too_old(version) {
            return Some(Err(RecorderError::FfmpegTooOld {
                version: version.to_owned(),
                path: path.to_owned(),
                hint: ffmpeg_install_hint(Platform::current()).to_owned(),
            }));
        }
        Some(Ok(Self {
            path: path.into(),
            version: version.into(),
        }))
    }

    /// One that does not exist.
    #[cfg(test)]
    pub(crate) fn fake(version: &str) -> Self {
        Self {
            path: Path::new("/nowhere/ffmpeg").into(),
            version: version.into(),
        }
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

    /// Runs it to the end, also if that is a bad one: for what it says about a file. `started` gets hold of the
    /// process, to stop it from another thread.
    pub(crate) fn ask<S: AsRef<OsStr>>(
        &self,
        what: &str,
        args: impl IntoIterator<Item = S>,
        limit: Duration,
        started: impl FnOnce(&Arc<Tree>),
    ) -> Result<Finished, RecorderError> {
        run(self.command().args(args), &[], limit, started)
            .map_err(RecorderError::io(format!("{what}: ffmpeg")))
    }

    /// Runs it to the end.
    pub(crate) fn run<S: AsRef<OsStr>>(
        &self,
        what: &str,
        args: impl IntoIterator<Item = S>,
        input: &[u8],
        limit: Duration,
    ) -> Result<Finished, RecorderError> {
        let output = run(self.command().args(args), input, limit, |_| {})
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

/// Whether a version is known to be older than 5.1, the first with `-fps_mode`. Builds of a
/// development version have no number that could be compared and get the benefit of the doubt.
fn is_too_old(version: &str) -> bool {
    let mut numbers = version
        .trim_start_matches('n')
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) < (5, 1),
        (Some(Ok(major)), _) => major < 5,
        _ => false,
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

/// Runs a program to its end, at most until `limit`. Then it is killed with everything it has started, as what is
/// called ffmpeg may be a script around the real one. `started` gets hold of it, to stop it earlier.
fn run(
    command: &mut Command,
    input: &[u8],
    limit: Duration,
    started: impl FnOnce(&Arc<Tree>),
) -> std::io::Result<Finished> {
    let (mut child, tree) = deck_process::spawn(
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let tree = Arc::new(tree);
    started(&tree);
    let names = names_in(command);
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let end = Instant::now() + limit;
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
        let mut pause = Duration::from_millis(1);
        let in_time = loop {
            // Something it left behind may still hold the pipes.
            if tree.has_exited(&mut child) && stdout.is_finished() && stderr.is_finished() {
                break true;
            }
            if Instant::now() >= end {
                tree.kill();
                break false;
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(50));
        };
        let text = |thread: thread::ScopedJoinHandle<'_, String>| thread.join().unwrap_or_default();
        let (stdout, stderr) = (text(stdout), text(stderr));
        let status = tree.reap(&mut child)?;
        if !in_time {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        Ok(Finished {
            ok: status.success(),
            stdout,
            stderr: without_names(&stderr, &names),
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

    /// What it started has the pipes, too. Killing only the script would mean waiting for its minute to end.
    #[cfg(unix)]
    #[test]
    fn a_script_is_stopped_with_what_it_started() {
        let run_it = |limit, started: &dyn Fn(&Arc<Tree>)| {
            let begun = Instant::now();
            let mut command = command(Path::new("/bin/sh"));
            command.args(["-c", "sleep 60 & wait"]);
            let result = run(&mut command, &[], limit, started);
            assert!(begun.elapsed() < Duration::from_secs(30));
            result
        };
        let late = run_it(Duration::from_millis(100), &|_| {}).unwrap_err();
        assert_eq!(late.kind(), std::io::ErrorKind::TimedOut);
        let stopped = run_it(Duration::from_secs(60), &|tree| tree.kill()).unwrap();
        assert!(!stopped.ok);
    }

    #[test]
    fn versions() {
        for old in ["4.4.2-0ubuntu0.22.04.1", "n4.4", "5.0.1", "3.4", "2.8.17"] {
            assert!(is_too_old(old), "{old}");
        }
        for new in [
            "5.1",
            "n9.1",
            "8.0.1",
            "N-109468-gd39b34123d",
            "2026-01-05-git-x",
            "6",
        ] {
            assert!(!is_too_old(new), "{new}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_old_one_is_a_typed_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ffmpeg");
        std::fs::write(
            &path,
            "#!/bin/sh\necho 'ffmpeg version 4.4.2-0ubuntu0.22.04.1 x'\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        // Another test may be starting a program and still hold the file open for writing.
        let error = (0..50)
            .find_map(|_| match Ffmpeg::locate(Some(&path)) {
                Err(RecorderError::FfmpegMissing { .. }) => {
                    thread::sleep(Duration::from_millis(20));
                    None
                }
                other => Some(other),
            })
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(&error, RecorderError::FfmpegTooOld { version, .. } if version.starts_with("4.4.2"))
        );
        assert!(error.to_string().contains("5.1 or newer"), "{error}");
    }

    #[test]
    fn files_are_not_named() {
        let mut command = command(Path::new("/usr/bin/ffmpeg"));
        command.args([
            "-i",
            "file:/home/you/a.mp4",
            "-i",
            "file:/home/you/a.mp4.srt",
            "-i",
            "pipe:0",
        ]);
        let names = names_in(&command);
        assert_eq!(names, ["/home/you/a.mp4.srt", "/home/you/a.mp4"]);
        let without = |text: &str| without_names(text, &names);
        assert_eq!(
            without("Error opening input file file:/home/you/a.mp4.srt."),
            "Error opening the file."
        );
        assert_eq!(
            without("file:/home/you/a.mp4: Invalid data; /home/you/a.mp4: x"),
            "the file: Invalid data; the file: x"
        );
    }

    #[test]
    fn messages_are_short() {
        let text = "SvtMalloc[info]: x\n[a] real\n\nConversion failed!\n";
        assert_eq!(last_words(text.lines()), "[a] real");
        assert_eq!(last_words("".lines()), "no error message");
    }
}
