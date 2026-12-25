//! Opening addresses and files and starting programs.
//!
//! | OS | Addresses and files | Showing a file | Status |
//! |---|---|---|---|
//! | Linux | `xdg-open`, or else `gio open` | `org.freedesktop.FileManager1` through `dbus-send`, or else the directory | runs here |
//! | Windows | Explorer, or else `ShellExecuteW` | `explorer /select` | not run on this OS yet |
//! | macOS | `/usr/bin/open` | `open -R` | not run on this OS yet |

use crate::browsers::BrowserId;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long to watch a helper such as `xdg-open` for an error before taking it to have worked.
const PATIENCE: Duration = Duration::from_millis(600);

/// A program to start, without a shell in between.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CommandLine {
    /// The program: a path, or a name to look up.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The directory to start in; `None` for the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Whether it needs a terminal window.
    #[serde(default)]
    pub terminal: bool,
}

impl CommandLine {
    /// A command line.
    pub fn new<S: Into<String>>(
        program: impl Into<String>,
        args: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: None,
            terminal: false,
        }
    }
}

/// Why something was not opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The program could not be started.
    #[error("cannot start {program}: {source}")]
    Start {
        /// Which one.
        program: String,
        /// Why.
        source: std::io::Error,
    },
    /// The system refused.
    #[error("cannot open {target}: {reason}")]
    Refused {
        /// What was to be opened.
        target: String,
        /// Why.
        reason: String,
    },
    /// There is no such file.
    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),
    /// Not an address that can be opened.
    #[error("{0:?} is not an address")]
    BadUrl(String),
    /// The browser is not installed.
    #[error("the browser {0} is not installed")]
    UnknownBrowser(BrowserId),
    /// No browser is known to be the default, so none can be told to open a private window.
    #[error("no default browser was found; choose one in the settings")]
    NoDefaultBrowser,
    /// The browser cannot be told to open a private window.
    #[error("{0} has no way to open a private window from outside")]
    NoPrivateWindows(String),
    /// The program is not installed any more.
    #[error("the application {0} is not installed")]
    UnknownApp(String),
    /// The program has no such action.
    #[error("{app} has no action {action}")]
    UnknownAppAction {
        /// The program.
        app: String,
        /// The action.
        action: String,
    },
    /// A helper program is missing.
    #[error("{what} needs {tools}, which is not installed")]
    MissingTool {
        /// What needs it.
        what: &'static str,
        /// What to install.
        tools: &'static str,
    },
}

/// Opens things. The palette goes through it for everything outside the application, so that tests
/// need no desktop.
///
/// The calls may wait for the system for a moment, up to about a second.
pub trait Opener: Send + Sync {
    /// Opens an address with the default program for its scheme.
    fn open_url(&self, url: &str) -> Result<(), OpenError>;
    /// Opens a file or directory with its default program.
    fn open_path(&self, path: &Path) -> Result<(), OpenError>;
    /// Shows a file in the file manager.
    fn reveal_path(&self, path: &Path) -> Result<(), OpenError>;
    /// Starts a program and leaves it running.
    fn run(&self, command: &CommandLine) -> Result<(), OpenError>;
}

/// The [`Opener`] of this system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemOpener;

impl SystemOpener {
    /// The opener.
    pub fn new() -> Self {
        Self
    }
}

fn start(command: &mut Command) -> Result<Child, OpenError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Signals to the deck's process group, such as Ctrl+C in a terminal, are not theirs.
        command.process_group(0);
    }
    command.spawn().map_err(|source| OpenError::Start {
        program: command.get_program().to_string_lossy().into_owned(),
        source,
    })
}

/// Lets a program run on its own. On Unix its parent has to take its exit status, or else it stays
/// behind as a zombie, so a thread waits for it that does nothing else.
fn leave(child: Child) {
    #[cfg(unix)]
    {
        let mut child = child;
        let waiting = std::thread::Builder::new()
            .name("palette-child".into())
            .stack_size(128 * 1024)
            .spawn(move || child.wait());
        if let Err(error) = waiting {
            log::warn!("cannot wait for a started program: {error}");
        }
    }
    #[cfg(not(unix))]
    drop(child);
}

/// Starts a helper that is expected to finish soon, and waits a moment for it to fail. `None` means
/// that it still runs, as `xdg-open` does while the browser it started is open.
#[cfg_attr(windows, allow(dead_code))]
fn start_and_watch(command: &mut Command) -> Result<Option<ExitStatus>, OpenError> {
    let mut child = start(command)?;
    let begin = Instant::now();
    while begin.elapsed() < PATIENCE {
        if let Ok(Some(status)) = child.try_wait() {
            return Ok(Some(status));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    leave(child);
    Ok(None)
}

fn launch(line: &CommandLine) -> Result<(), OpenError> {
    let home = std::env::home_dir();
    let dir = line.cwd.as_ref().or(home.as_ref()).filter(|d| d.is_dir());
    // Without a file of this name, starting it here tells what is wrong.
    #[cfg(windows)]
    if Path::new(&line.program).is_file() {
        let dir = dir.map(PathBuf::as_path);
        if crate::windows_shell::start(Path::new(&line.program), &line.args, dir) {
            return Ok(());
        }
    }
    let mut command = Command::new(&line.program);
    command.args(&line.args);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    leave(start(&mut command)?);
    Ok(())
}

impl Opener for SystemOpener {
    fn open_url(&self, url: &str) -> Result<(), OpenError> {
        check_url(url)?;
        platform::open(url)
    }

    fn open_path(&self, path: &Path) -> Result<(), OpenError> {
        // "shell:" names a virtual folder of Windows, not a file.
        if !(cfg!(windows) && path.to_string_lossy().starts_with("shell:")) && !path.exists() {
            return Err(OpenError::Missing(path.to_owned()));
        }
        platform::open(path)
    }

    fn reveal_path(&self, path: &Path) -> Result<(), OpenError> {
        if !path.exists() {
            return Err(OpenError::Missing(path.to_owned()));
        }
        platform::reveal(path)
    }

    fn run(&self, command: &CommandLine) -> Result<(), OpenError> {
        if command.terminal {
            launch(&platform::in_terminal(command)?)
        } else {
            launch(command)
        }
    }
}

/// Refuses what is not an address, before it reaches a system call or command line that would take
/// it for a file or an option.
pub(crate) fn check_url(url: &str) -> Result<(), OpenError> {
    let fine = url
        .split_once(':')
        .is_some_and(|(scheme, rest)| crate::address::is_scheme(scheme) && !rest.is_empty())
        && !url.contains(|c: char| c.is_control() || c.is_whitespace());
    if fine {
        Ok(())
    } else {
        Err(OpenError::BadUrl(url.to_owned()))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::*;
    use std::ffi::OsStr;

    pub fn open(target: impl AsRef<OsStr>) -> Result<(), OpenError> {
        let target = target.as_ref();
        let mut reason = None;
        for (program, args) in [("xdg-open", &[][..]), ("gio", &["open"][..])] {
            match start_and_watch(Command::new(program).args(args).arg(target)) {
                Ok(None) => return Ok(()),
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => reason = Some(format!("{program} failed ({status})")),
                Err(OpenError::Start { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Err(match reason {
            Some(reason) => OpenError::Refused {
                target: target.to_string_lossy().into_owned(),
                reason,
            },
            None => OpenError::MissingTool {
                what: "opening files and web pages",
                tools: "xdg-utils",
            },
        })
    }

    pub fn reveal(path: &Path) -> Result<(), OpenError> {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if let Ok(uri) = url::Url::from_file_path(&absolute) {
            // dbus-send splits arrays at commas.
            let uri = uri.as_str().replace(',', "%2C");
            let shown = start_and_watch(Command::new("dbus-send").args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
                &format!("array:string:{uri}"),
                "string:",
            ]));
            if matches!(shown, Ok(None)) || matches!(shown, Ok(Some(s)) if s.success()) {
                return Ok(());
            }
        }
        open(absolute.parent().unwrap_or(&absolute))
    }

    /// Terminals and the arguments after which each takes a command.
    const TERMINALS: &[(&str, &[&str])] = &[
        ("xdg-terminal-exec", &[]),
        ("konsole", &["-e"]),
        ("ptyxis", &["--"]),
        ("gnome-terminal", &["--"]),
        ("kgx", &["--"]),
        ("ghostty", &["-e"]),
        ("kitty", &[]),
        ("alacritty", &["-e"]),
        ("foot", &[]),
        ("wezterm", &["start", "--"]),
        ("xfce4-terminal", &["-x"]),
        ("tilix", &["-e"]),
        ("x-terminal-emulator", &["-e"]),
        ("xterm", &["-e"]),
    ];

    pub fn in_terminal(line: &CommandLine) -> Result<CommandLine, OpenError> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let favorite = std::env::var("TERMINAL").ok();
        wrap(line, favorite.as_deref(), |program| {
            crate::apps::xdg::find_program(program, &dirs).is_some()
        })
        .ok_or(OpenError::MissingTool {
            what: "this application",
            tools: "a terminal emulator",
        })
    }

    fn wrap(
        line: &CommandLine,
        favorite: Option<&str>,
        installed: impl Fn(&str) -> bool,
    ) -> Option<CommandLine> {
        let known = |name: &str| {
            let name = name.rsplit('/').next().unwrap_or(name);
            TERMINALS.iter().find(|t| t.0 == name)
        };
        let (terminal, args) = match favorite.filter(|t| !t.is_empty() && installed(t)) {
            // Nearly every other terminal takes xterm's "-e".
            Some(terminal) => (terminal, known(terminal).map_or(&["-e"][..], |t| t.1)),
            None => *TERMINALS.iter().find(|t| installed(t.0))?,
        };
        let args = args.iter().map(|arg| (*arg).to_owned());
        Some(CommandLine {
            program: terminal.to_owned(),
            args: args
                .chain([line.program.clone()])
                .chain(line.args.iter().cloned())
                .collect(),
            cwd: line.cwd.clone(),
            terminal: false,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_terminal_is_put_around_the_command() {
            let line = CommandLine::new("htop", ["-d", "5"]);
            let wrap = |favorite, have: &[&str]| {
                wrap(&line, favorite, |program| have.contains(&program))
                    .map(|line| format!("{} {}", line.program, line.args.join(" ")))
            };
            assert_eq!(
                wrap(None, &["foot", "xterm"]).as_deref(),
                Some("foot htop -d 5")
            );
            assert_eq!(
                wrap(Some("wezterm"), &["wezterm", "foot"]).as_deref(),
                Some("wezterm start -- htop -d 5")
            );
            assert_eq!(
                wrap(Some("mine"), &["mine"]).as_deref(),
                Some("mine -e htop -d 5")
            );
            assert_eq!(wrap(Some("gone"), &[]), None);
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::ffi::OsStr;

    const OPEN: &str = "/usr/bin/open";

    fn watch(command: &mut Command, target: &OsStr) -> Result<(), OpenError> {
        match start_and_watch(command)? {
            Some(status) if !status.success() => Err(OpenError::Refused {
                target: target.to_string_lossy().into_owned(),
                reason: format!("open failed ({status})"),
            }),
            _ => Ok(()),
        }
    }

    pub fn open(target: impl AsRef<OsStr>) -> Result<(), OpenError> {
        let target = target.as_ref();
        watch(Command::new(OPEN).arg(target), target)
    }

    pub fn reveal(path: &Path) -> Result<(), OpenError> {
        let command = &mut Command::new(OPEN);
        watch(command.arg("-R").arg(path), path.as_os_str())
    }

    /// Nothing the palette finds on macOS asks for a terminal: programs there are bundles.
    pub fn in_terminal(_: &CommandLine) -> Result<CommandLine, OpenError> {
        Err(OpenError::MissingTool {
            what: "this application",
            tools: "a terminal to run it in",
        })
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::process::CommandExt;

    pub fn open(target: impl AsRef<OsStr>) -> Result<(), OpenError> {
        crate::windows_shell::execute(target.as_ref())
    }

    pub fn reveal(path: &Path) -> Result<(), OpenError> {
        // Explorer has its own quoting rules. A path cannot contain a quote. Its exit code says
        // nothing.
        let mut command = Command::new("explorer.exe");
        command.raw_arg(format!("/select,\"{}\"", path.display()));
        leave(start(&mut command)?);
        Ok(())
    }

    /// The console host opens a window by itself.
    pub fn in_terminal(line: &CommandLine) -> Result<CommandLine, OpenError> {
        Ok(CommandLine {
            terminal: false,
            ..line.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_pass() {
        for url in [
            "https://example.com/?q=a%20b",
            "mailto:a@example.com",
            "steam://run/1",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
        for url in [
            "",
            "--incognito",
            "-x:y",
            "C:\\Windows\\notepad.exe",
            "/etc/passwd",
            "https:",
            "https://a b",
            "https://a\n",
        ] {
            assert!(matches!(check_url(url), Err(OpenError::BadUrl(_))), "{url}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn programs_are_started_and_collected() {
        let opener = SystemOpener::new();
        let dir = tempfile::tempdir().unwrap();
        let script = "echo \"$1\" > out; echo $$ > new; mv new pid";
        let line = CommandLine {
            cwd: Some(dir.path().to_owned()),
            ..CommandLine::new("sh", ["-c", script, "sh", "a  b; $HOME"])
        };
        opener.run(&line).unwrap();
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let begin = Instant::now();
            while !done() {
                assert!(begin.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let pid = dir.path().join("pid");
        wait("the program does not finish", &|| pid.exists());
        let out = std::fs::read_to_string(dir.path().join("out")).unwrap();
        assert_eq!(out, "a  b; $HOME\n");
        // A zombie still has its entry; nothing else is started that could collect it.
        #[cfg(target_os = "linux")]
        {
            let pid = std::fs::read_to_string(pid).unwrap();
            let entry = Path::new("/proc").join(pid.trim());
            wait("the program was not collected", &|| !entry.exists());
        }

        let missing = opener.run(&CommandLine::new("deck-no-such-program", [""; 0]));
        assert!(matches!(missing, Err(OpenError::Start { .. })));
        let missing = opener.open_path(Path::new("/no/such/file"));
        assert!(matches!(missing, Err(OpenError::Missing(_))));
    }
}
