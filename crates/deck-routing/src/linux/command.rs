//! Runs PipeWire's command line tools.

use crate::error::{Result, RoutingError};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The tools answer within milliseconds. One that hangs means that the server does.
pub(super) const TIMEOUT: Duration = Duration::from_secs(10);

/// Where a program is, if it is installed.
pub(super) fn find(program: &str) -> Option<PathBuf> {
    deck_core::executables::find(program)
}

/// A command with untranslated messages and numbers.
pub(super) fn command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("LC_ALL", "C").stdin(Stdio::null());
    command
}

/// What a finished command printed.
pub(super) struct Output {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub status: ExitStatus,
}

/// Runs a command to its end, whatever its exit status is.
fn output(timeout: Duration, program: &str, args: &[&str]) -> Result<Output> {
    let failed = |message: String| RoutingError::Command {
        command: format!("{program} {}", args.join(" ")),
        message,
    };
    log::debug!("running {program} {args:?}");
    let mut child = command(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(e.to_string()))?;
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(10));
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(match result {
                    Err(e) => e.to_string(),
                    _ => format!("no answer within {timeout:.1?}"),
                }));
            }
        }
    };
    let join = |reader: std::thread::JoinHandle<Vec<u8>>| reader.join().unwrap_or_default();
    Ok(Output {
        stdout: join(stdout),
        stderr: String::from_utf8_lossy(&join(stderr)).trim().to_owned(),
        status,
    })
}

/// Reads a pipe on its own thread, so that a child never waits for room in it.
fn read_all(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Runs a command and returns what it printed, or an error if it failed.
pub(super) fn run(program: &str, args: &[&str]) -> Result<Vec<u8>> {
    run_within(TIMEOUT, program, args)
}

/// Like [`run`], with another limit.
pub(super) fn run_within(timeout: Duration, program: &str, args: &[&str]) -> Result<Vec<u8>> {
    let output = output(timeout, program, args)?;
    // pw-cli reports a failure in its output and still exits with 0.
    let text = String::from_utf8_lossy(&output.stdout);
    let reported = text
        .lines()
        .chain(output.stderr.lines())
        .find_map(|line| line.trim().strip_prefix("Error: "))
        .filter(|_| program == "pw-cli");
    if output.status.success() && reported.is_none() {
        return Ok(output.stdout);
    }
    let message = match reported {
        Some(message) => message.trim_matches('"').to_owned(),
        None if output.stderr.is_empty() => output.status.to_string(),
        None => output.stderr,
    };
    let lower = message.to_lowercase();
    if lower.contains("host is down")
        || lower.contains("can't connect")
        || lower.contains("failed to connect")
        || lower.contains("could not connect")
    {
        return Err(RoutingError::Unavailable(format!(
            "{message}; check that PipeWire runs in this session (systemctl --user status pipewire)"
        )));
    }
    Err(RoutingError::Command {
        command: format!("{program} {}", args.join(" ")),
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_failures() {
        assert_eq!(run("echo", &["hi"]).unwrap(), b"hi\n");
        let error = run("sh", &["-c", "echo no >&2; exit 3"]).unwrap_err();
        assert!(matches!(&error, RoutingError::Command { message, .. } if message == "no"));
        let error = run(
            "sh",
            &["-c", "echo can\\'t connect: Host is down >&2; exit 1"],
        );
        assert!(matches!(error, Err(RoutingError::Unavailable(_))));
        assert!(run("rizzy-deck-no-such-program", &[]).is_err());
        assert!(find("sh").is_some() && find("rizzy-deck-no-such-program").is_none());
    }

    #[test]
    fn a_lot_of_output_does_not_block() {
        let output = run("sh", &["-c", "head -c 1000000 /dev/zero"]).unwrap();
        assert_eq!(output.len(), 1_000_000);
    }
}
