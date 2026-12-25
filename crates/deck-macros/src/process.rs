//! Starting programs.
//!
//! On Windows a program is looked for like in a terminal, so `npm` finds `npm.cmd`, and starts
//! without a console window. What is not a program, such as a document or a shortcut, is opened as
//! Explorer would. Not run on this OS yet.

#[cfg(windows)]
mod shell;

use crate::host::ActionError;
#[cfg(windows)]
use deck_core::programs;
use std::io;
use std::process::{Child, Command, Stdio};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// A program a macro started. Dropping it lets the program run on.
pub trait RunningProgram: Send {
    /// How it ended, or `None` while it runs. Does not block.
    fn try_wait(&mut self) -> Result<Option<Exit>, ActionError>;
}

/// How a program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    /// Its exit code; `None` when a signal ended it.
    pub code: Option<i32>,
}

impl Exit {
    /// Whether it reported success.
    pub fn success(self) -> bool {
        self.code == Some(0)
    }
}

/// Starts a program that outlives the macro and the deck, with no input and its output discarded.
///
/// On Unix it gets a process group of its own, so that Ctrl+C in the terminal the deck was started
/// from does not reach it.
///
/// On Windows `program` may also be a document, a shortcut or a program that only the shell knows,
/// such as `chrome`. If Windows hands it to a program that is open already, there is nothing to wait
/// for, and it counts as done.
pub fn spawn(program: &str, args: &[String]) -> Result<Box<dyn RunningProgram>, ActionError> {
    #[cfg(windows)]
    let found = {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let extensions = std::env::var("PATHEXT");
        let extensions = extensions
            .as_deref()
            .unwrap_or(programs::DEFAULT_EXTENSIONS);
        match programs::find(program, std::env::split_paths(&path), extensions) {
            Some(found) if programs::is_program(&found) => found,
            Some(found) => return shell::open(&found.to_string_lossy(), args),
            None => return shell::open(program, args),
        }
    };
    #[cfg(windows)]
    let mut command = Command::new(found);
    #[cfg(not(windows))]
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    match command.spawn() {
        Ok(child) => Ok(Box::new(ChildProgram(Some(child)))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(ActionError::Failed(format!(
            "there is no program {program:?}"
        ))),
        Err(error) => Err(ActionError::Failed(format!(
            "{program:?} did not start: {error}"
        ))),
    }
}

/// `None` once the child has been waited for.
struct ChildProgram(Option<Child>);

impl RunningProgram for ChildProgram {
    fn try_wait(&mut self) -> Result<Option<Exit>, ActionError> {
        let Some(child) = &mut self.0 else {
            return Err(ActionError::Failed("the program has ended already".into()));
        };
        let status = child.try_wait().map_err(ActionError::failed)?;
        Ok(status.map(|status| {
            self.0 = None;
            Exit {
                code: status.code(),
            }
        }))
    }
}

impl Drop for ChildProgram {
    /// On Unix a child nobody waits for stays in the process table as a zombie.
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        if cfg!(unix) && !matches!(child.try_wait(), Ok(Some(_))) {
            let reaper = std::thread::Builder::new()
                .name("macro-reaper".into())
                .stack_size(64 * 1024)
                .spawn(move || drop(child.wait()));
            if let Err(error) = reaper {
                log::warn!("a program started by a macro will stay as a zombie: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_is_named() {
        let error = spawn("rizzy-deck-no-such-program", &[]).err().unwrap();
        assert_eq!(
            error.to_string(),
            "there is no program \"rizzy-deck-no-such-program\""
        );
    }

    #[cfg(unix)]
    #[test]
    fn exit_codes_arrive() {
        let args = ["-c".to_owned(), "exit 3".to_owned()];
        let mut program = spawn("sh", &args).unwrap();
        let exit = loop {
            if let Some(exit) = program.try_wait().unwrap() {
                break exit;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(exit.code, Some(3));
        assert!(!exit.success());
        assert!(program.try_wait().is_err());
    }
}
