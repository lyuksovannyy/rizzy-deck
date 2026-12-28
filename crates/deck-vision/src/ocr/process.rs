//! Running a program that gets a file and answers, within a time and until it is told to stop.

use super::OcrError;
use crate::Cancel;
use deck_core::platform::PlatformError;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a cancellation is looked for.
const TICK: Duration = Duration::from_millis(10);

/// What a program answered.
pub(super) struct Output {
    pub is_success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(super) fn run<S: AsRef<OsStr>>(
    program: &Path,
    args: impl IntoIterator<Item = S>,
    input: Arc<[u8]>,
    deadline: Instant,
    cancel: &Cancel,
) -> Result<Output, OcrError> {
    let mut command = Command::new(program);
    command
        .args(args)
        // More threads make it slower: they wait for each other.
        .env("OMP_THREAD_LIMIT", "4")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, tree) = deck_process::spawn(&mut command).map_err(start_error)?;
    let failed = |error: std::io::Error| OcrError::Failed {
        detail: error.to_string(),
    };

    // One thread for each pipe, or a full one would stop the program for ever.
    let (sender, answers) = flume::unbounded();
    let read = |pipe: Option<Box<dyn Read + Send>>, is_error: bool| {
        let sender = sender.clone();
        let read = move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            let _ = sender.send((is_error, bytes));
        };
        std::thread::Builder::new().spawn(read)
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let started = read(stdout.map(|pipe| Box::new(pipe) as _), false)
        .and_then(|_| read(stderr.map(|pipe| Box::new(pipe) as _), true))
        .and_then(|_| {
            std::thread::Builder::new().spawn(move || {
                // Fails if the program ends before it read everything; its answer says why.
                let _ = stdin.map(|mut stdin| stdin.write_all(&input));
            })
        });

    let (mut stdout, mut stderr) = (None, None);
    let mut result = started.map(|_| ()).map_err(failed);
    // A program may close its output before it ends.
    while result.is_ok() && (stdout.is_none() || stderr.is_none() || !tree.has_exited(&mut child)) {
        if cancel.is_cancelled() {
            result = Err(OcrError::Cancelled);
        } else if Instant::now() >= deadline {
            result = Err(OcrError::TimedOut);
        } else if stdout.is_some() && stderr.is_some() {
            std::thread::sleep(TICK);
        } else if let Ok((is_error, bytes)) = answers.recv_timeout(TICK) {
            match is_error {
                true => stderr = Some(bytes),
                false => stdout = Some(bytes),
            }
        }
    }
    tree.kill();
    let status = tree.reap(&mut child).map_err(failed)?;
    result.map(|()| Output {
        is_success: status.success(),
        stdout: stdout.unwrap_or_default(),
        stderr: stderr.unwrap_or_default(),
    })
}

fn start_error(error: std::io::Error) -> OcrError {
    match error.kind() {
        ErrorKind::Unsupported => {
            PlatformError::unsupported("Reading text", "programs cannot be started safely here")
                .into()
        }
        _ => OcrError::Failed {
            detail: format!("Tesseract could not be started: {error}"),
        },
    }
}
