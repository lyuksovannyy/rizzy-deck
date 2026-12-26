//! The command line.
//!
//! The same executable is the application and its remote control: with a command, a second process
//! hands it to the running one over [`crate::ipc`]. Desktop shortcuts and scripts use this.

use deck_core::serde_json::{self, Value};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;

/// What `--help` prints.
pub const HELP: &str = "\
rizzy-deck: command palette, clipboard history, emoji picker, macros, radial menus,
soundboard, mixer and recorder

Usage: rizzy-deck [--minimized]
       rizzy-deck <command>

Commands, carried out by the running rizzy-deck (which is started if need be):
  toggle-palette        Open the command palette, or close it
  show                  Open the main window
  hide                  Close the palette and the main window, and keep running
  quit                  Quit rizzy-deck
  settings [id]         Open the settings, at a setting such as \"appearance.accent\"
  invoke <id> [json]    Run any command of the palette by its id, with JSON arguments:
                        \"invoke clipboard.history\" opens the clipboard history, and
                        \"invoke emoji.toggle\" the emoji picker

Options:
  --minimized           Start in the tray without opening a window; does nothing when
                        rizzy-deck is running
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
    /// Whether it makes sense to start the application just to carry this out.
    pub fn starts_app(&self) -> bool {
        !matches!(self, Self::Hide | Self::Quit)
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

impl Cli {
    /// Parses the arguments after the program's name.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, CliError> {
        let args = args
            .into_iter()
            .map(|arg| arg.into_string().map_err(|_| CliError::NotUnicode))
            .collect::<Result<Vec<_>, _>>()?;
        let mut args = args.into_iter();
        let Some(first) = args.next() else {
            return Ok(Self::Run { minimized: false });
        };
        let parsed = match first.as_str() {
            "--minimized" => Self::Run { minimized: true },
            "-h" | "--help" | "help" => Self::Help,
            "-V" | "--version" => Self::Version,
            "toggle-palette" => Self::Send(RemoteCommand::TogglePalette),
            "show" => Self::Send(RemoteCommand::Show),
            "hide" => Self::Send(RemoteCommand::Hide),
            "quit" => Self::Send(RemoteCommand::Quit),
            "settings" => Self::Send(RemoteCommand::Settings { id: args.next() }),
            "invoke" => {
                let id = args.next().ok_or(CliError::MissingId)?;
                let args = match args.next() {
                    Some(json) => serde_json::from_str(&json)
                        .map_err(|error| CliError::BadJson(error.to_string()))?,
                    None => Value::Null,
                };
                Self::Send(RemoteCommand::Invoke { id, args })
            }
            _ => return Err(CliError::Unknown(first)),
        };
        match args.next() {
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

    #[test]
    fn remote_commands_survive_the_wire() {
        for command in [
            RemoteCommand::TogglePalette,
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
