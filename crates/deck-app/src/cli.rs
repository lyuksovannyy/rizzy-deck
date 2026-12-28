//! The command line.
//!
//! The same executable is the application and its remote control: with a command, a second process
//! hands it to the running one over [`crate::ipc`]. Desktop shortcuts and scripts use this.

use deck_clipboard::content::{Content, URIS};
use deck_core::serde_json::{self, Value};
pub use deck_media::AnyPath as SentPath;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// What `--help` prints.
pub const HELP: &str = "\
rizzy-deck: command palette, clipboard history, emoji picker, macros, radial menus,
soundboard, mixer and recorder

Usage: rizzy-deck [--minimized]
       rizzy-deck <command>
       rizzy-deck [--] <file>...

Commands, carried out by the running rizzy-deck (which is started if need be):
  toggle-palette        Open the command palette, or close it
  show                  Open the main window
  hide                  Close all windows. The tray icon and the shortcuts go on working
  quit                  Quit rizzy-deck
  settings [id]         Open the settings, at a setting such as \"appearance.accent\"
  open [file]...        Show pictures, videos and sounds in a window of their own, as rizzy-deck
                        does with files and no command. Next and Previous go through the
                        folder of a single file, and a folder opens at its first picture.
                        Without a file you can drop one there. When rizzy-deck is not running,
                        only this window starts, and ends when you close it
  invoke <id> [json]    Run any command of the palette by its id, with JSON arguments:
                        \"invoke clipboard.history\" opens the clipboard history, and
                        \"invoke emoji.toggle\" the emoji picker

Options:
  --minimized           Start in the tray without opening a window; does nothing when
                        rizzy-deck is running, unless that is only a window with files
  --                    What follows are files, whatever they are called
  -h, --help            Print this help
  -V, --version         Print the version

Environment:
  RIZZY_DECK_HOME       Keep all files below this directory, as a separate instance
  RIZZY_DECK_LOG        error, warn, info (default), debug or trace
  RIZZY_DECK_NO_INPUT_DEVICES
                        With 1, create no virtual keyboard or mouse, read no input device and
                        install no input hook
";

/// A request to the running instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum RemoteCommand {
    /// Open or close the palette.
    TogglePalette,
    /// Open the main window.
    Show,
    /// Start what the process leaves out that was started for the viewer alone. The whole application ignores it.
    /// Nobody types this: a second process sends it that was started without a window.
    StartDeck,
    /// Close every window.
    Hide,
    /// End the process.
    Quit,
    /// Open the settings page.
    Settings {
        /// The setting to scroll to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Show files in a window of their own.
    Open {
        /// The files, or a folder. None for an empty window.
        files: Vec<SentPath>,
        /// The right to come to the front, which a desktop with Wayland gave to the process that asks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activation: Option<String>,
    },
    /// Invoke a command of the registry.
    Invoke {
        /// The command's id.
        id: String,
        /// Its arguments, or null.
        #[serde(default)]
        args: Value,
    },
}

impl RemoteCommand {
    /// Shows these files, which are named as seen from the folder of this process. They may be URLs of files.
    fn open(files: impl IntoIterator<Item = OsString>) -> Self {
        let absolute = |file: OsString| {
            let file = file_of_url(&file).unwrap_or(file.into());
            // Fails for an empty name, which is no file in any case.
            SentPath(std::path::absolute(&file).unwrap_or(file))
        };
        Self::Open {
            files: files.into_iter().map(absolute).collect(),
            activation: None,
        }
    }

    /// Whether it makes sense to start the application just to carry this out.
    pub fn starts_app(&self) -> bool {
        !matches!(self, Self::Hide | Self::Quit)
    }

    /// Whether it takes more than the viewer.
    pub fn needs_deck(&self) -> bool {
        !matches!(self, Self::Open { .. } | Self::Hide | Self::Quit)
    }
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq)]
pub enum Cli {
    /// Start the application, or show the one that runs.
    Run {
        /// Whether to start without a window.
        minimized: bool,
    },
    /// Send a command to the running application.
    Send(RemoteCommand),
    /// Print the help.
    Help,
    /// Print the version.
    Version,
}

/// A command line that makes no sense. The text says what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    /// The first word is not a command.
    #[error("unknown command or option {0:?}")]
    Unknown(String),
    /// An argument is not needed.
    #[error("unexpected argument {0:?}")]
    Unexpected(String),
    /// `invoke` without an id.
    #[error("\"invoke\" needs the id of a command")]
    MissingId,
    /// The arguments of `invoke` do not parse.
    #[error("the arguments are not valid JSON: {0}")]
    BadJson(String),
    /// An argument is not Unicode.
    #[error("an argument is not valid UTF-8")]
    NotUnicode,
}

/// The files that these addresses name, without those of something else.
pub(crate) fn files_of_urls(urls: &[String]) -> Vec<PathBuf> {
    let files = urls.iter().map(|url| file_of_url(OsStr::new(url)));
    files.flatten().collect()
}

/// The file that "file:///home/you/a%20b.png" names.
fn file_of_url(url: &OsStr) -> Option<PathBuf> {
    let url = url.to_str().filter(|url| is_file_url(url))?;
    let list = Content::new().with(URIS, format!("file:{}", &url[5..]).into_bytes());
    list.files()?.pop()
}

fn is_file_url(word: &str) -> bool {
    word.get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("file:"))
}

/// Whether a word that is no command is meant as a file.
fn is_file(word: &OsStr) -> bool {
    let bytes = word.as_encoded_bytes();
    let has_folder = bytes.contains(&b'/') || (cfg!(windows) && bytes.contains(&b'\\'));
    has_folder || word.to_str().is_some_and(is_file_url) || Path::new(word).exists()
}

/// The files that are asked for. An option is an error, unless "--" is before it.
fn files(words: &[OsString]) -> Result<Cli, CliError> {
    let mut files = Vec::with_capacity(words.len());
    let mut are_options_over = false;
    for word in words {
        if are_options_over || !word.as_encoded_bytes().starts_with(b"-") {
            files.push(word.clone());
        } else if word == "--" {
            are_options_over = true;
        } else {
            return Err(CliError::Unknown(word.to_string_lossy().into_owned()));
        }
    }
    Ok(Cli::Send(RemoteCommand::open(files)))
}

impl Cli {
    /// Parses the arguments after the program's name.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, CliError> {
        let args: Vec<OsString> = args.into_iter().collect();
        match args.split_first() {
            None => Ok(Self::Run { minimized: false }),
            Some((first, files_of_it)) if first == "open" => files(files_of_it),
            Some((first, _)) if first == "--" => files(&args),
            // A command goes before a file with the same name.
            Some((first, rest)) => match Self::parse_command(first, rest) {
                Err(CliError::Unknown(_)) if is_file(first) => files(&args),
                parsed => parsed,
            },
        }
    }

    fn parse_command(first: &OsStr, rest: &[OsString]) -> Result<Self, CliError> {
        let mut args = rest.iter();
        let mut next = || {
            let arg = args.next().map(|arg| arg.clone().into_string());
            arg.transpose().map_err(|_| CliError::NotUnicode)
        };
        let first = first.to_string_lossy();
        let parsed = match &*first {
            "--minimized" => Self::Run { minimized: true },
            "-h" | "--help" | "help" => Self::Help,
            "-V" | "--version" => Self::Version,
            "toggle-palette" => Self::Send(RemoteCommand::TogglePalette),
            "show" => Self::Send(RemoteCommand::Show),
            "hide" => Self::Send(RemoteCommand::Hide),
            "quit" => Self::Send(RemoteCommand::Quit),
            "settings" => Self::Send(RemoteCommand::Settings { id: next()? }),
            "invoke" => {
                let id = next()?.ok_or(CliError::MissingId)?;
                let args = match next()? {
                    Some(json) => serde_json::from_str(&json)
                        .map_err(|error| CliError::BadJson(error.to_string()))?,
                    None => Value::Null,
                };
                Self::Send(RemoteCommand::Invoke { id, args })
            }
            _ => return Err(CliError::Unknown(first.into_owned())),
        };
        match next()? {
            Some(extra) => Err(CliError::Unexpected(extra)),
            None => Ok(parsed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::serde_json::json;

    fn parse(args: &[&str]) -> Result<Cli, CliError> {
        Cli::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_every_command() {
        let send = |command| Ok(Cli::Send(command));
        assert_eq!(parse(&[]), Ok(Cli::Run { minimized: false }));
        assert_eq!(parse(&["--minimized"]), Ok(Cli::Run { minimized: true }));
        assert_eq!(parse(&["-h"]), Ok(Cli::Help));
        assert_eq!(parse(&["--version"]), Ok(Cli::Version));
        assert_eq!(
            parse(&["toggle-palette"]),
            send(RemoteCommand::TogglePalette)
        );
        assert_eq!(parse(&["show"]), send(RemoteCommand::Show));
        assert_eq!(parse(&["hide"]), send(RemoteCommand::Hide));
        assert_eq!(parse(&["quit"]), send(RemoteCommand::Quit));
        assert_eq!(
            parse(&["settings", "appearance.accent"]),
            send(RemoteCommand::Settings {
                id: Some("appearance.accent".into())
            })
        );
        assert_eq!(
            parse(&["invoke", "app.quit"]),
            send(RemoteCommand::Invoke {
                id: "app.quit".into(),
                args: Value::Null
            })
        );
        assert_eq!(
            parse(&[
                "invoke",
                "settings.open",
                r#"{"id":"general.close_to_tray"}"#
            ]),
            send(RemoteCommand::Invoke {
                id: "settings.open".into(),
                args: json!({"id": "general.close_to_tray"})
            })
        );
    }

    #[test]
    fn rejects_nonsense() {
        assert_eq!(parse(&["fly"]), Err(CliError::Unknown("fly".into())));
        assert_eq!(
            parse(&["show", "me"]),
            Err(CliError::Unexpected("me".into()))
        );
        assert_eq!(parse(&["invoke"]), Err(CliError::MissingId));
        assert!(matches!(
            parse(&["invoke", "a.b", "{"]),
            Err(CliError::BadJson(_))
        ));
    }

    /// The files that are to be opened.
    fn opened(args: &[&str]) -> Vec<PathBuf> {
        match parse(args) {
            Ok(Cli::Send(RemoteCommand::Open { files, .. })) => {
                files.into_iter().map(|SentPath(file)| file).collect()
            }
            other => panic!("{args:?}: {other:?}"),
        }
    }

    #[test]
    fn files_are_told_from_commands() {
        let here = std::env::current_dir().unwrap();
        assert!(opened(&["open"]).is_empty());
        assert_eq!(
            opened(&["open", "a.png", "show"]),
            [here.join("a.png"), here.join("show")]
        );
        // This one is there, and the other one has a folder.
        assert_eq!(opened(&["Cargo.toml"]), [here.join("Cargo.toml")]);
        assert_eq!(
            opened(&["gone/a.png", "b"]),
            [here.join("gone/a.png"), here.join("b")]
        );
        assert_eq!(
            parse(&["gone.png"]),
            Err(CliError::Unknown("gone.png".into()))
        );
        // Commands go first, also where a file has the name.
        assert_eq!(parse(&["show"]), Ok(Cli::Send(RemoteCommand::Show)));
        assert_eq!(opened(&["--", "show"]), [here.join("show")]);
        assert_eq!(
            opened(&["open", "--", "-a.png", "--"]),
            [here.join("-a.png"), here.join("--")]
        );
        for args in [
            &["open", "-a.png"][..],
            &["Cargo.toml", "--minimized"],
            &["-a/b"],
        ] {
            let parsed = parse(args);
            assert!(
                matches!(parsed, Err(CliError::Unknown(_))),
                "{args:?}: {parsed:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn urls_name_files() {
        let file = PathBuf::from("/home/you/a b.png");
        assert_eq!(
            opened(&["file:///home/you/a%20b.png"]),
            std::slice::from_ref(&file)
        );
        assert_eq!(
            opened(&["open", "FILE://localhost/home/you/a%20b.png"]),
            [file]
        );
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_unicode_arrive() {
        use std::os::unix::ffi::OsStringExt as _;
        let name = || OsString::from_vec(b"/home/you/\xff.png".to_vec());
        for args in [vec![name()], vec!["open".into(), name()]] {
            let Ok(Cli::Send(command)) = Cli::parse(args) else {
                panic!("a file");
            };
            let text = serde_json::to_string(&command).unwrap();
            let arrived = serde_json::from_str::<RemoteCommand>(&text).unwrap();
            assert_eq!(arrived, command);
            let RemoteCommand::Open { files, .. } = arrived else {
                panic!("files");
            };
            assert_eq!(files[0].0.as_os_str(), name());
            assert_eq!(format!("{:?}", files[0]), "AnyPath(..)");
        }
        let settings = ["settings".into(), name()];
        assert_eq!(Cli::parse(settings), Err(CliError::NotUnicode));
    }

    #[test]
    fn remote_commands_survive_the_wire() {
        for command in [
            RemoteCommand::open(["a.png".into()]),
            RemoteCommand::TogglePalette,
            RemoteCommand::StartDeck,
            RemoteCommand::Settings { id: None },
            RemoteCommand::Invoke {
                id: "a.b".into(),
                args: json!([1, "two"]),
            },
        ] {
            let text = serde_json::to_string(&command).unwrap();
            assert_eq!(
                serde_json::from_str::<RemoteCommand>(&text).unwrap(),
                command
            );
        }
    }
}
