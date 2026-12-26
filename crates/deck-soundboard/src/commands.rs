//! Commands that let the palette and macros use the soundboard.
//!
//! | Command | Arguments | Does |
//! |---|---|---|
//! | `soundboard.play` | a sound | What a click on its button does |
//! | `soundboard.press`, `soundboard.release` | a sound | Holds its button down, and lets go |
//! | `soundboard.stop` | a sound | Stops that sound |
//! | `soundboard.stop_all` | | Stops everything |
//! | `soundboard.pause`, `soundboard.resume`, `soundboard.toggle_pause` | | Pauses or continues everything |
//! | `soundboard.board.next`, `soundboard.board.previous` | | Opens another board |
//! | `soundboard.board.open` | a board | Opens that board |
//! | `soundboard.play.<id>`, `soundboard.board.open.<id>` | | One command per sound and board, for the palette |
//!
//! A sound or board is given as its id or its name, either as a string or as `{"sound": "..."}` or
//! `{"board": "..."}`.

use crate::model::{BoardId, SoundIcon, SoundId};
use crate::soundboard::{Inner, Soundboard};
use deck_core::command::{CommandHandler, category};
use deck_core::prelude::{Command, CommandError, CommandId, CommandRegistry, Invocation};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

/// The registries that have the commands, and what each of them has.
#[derive(Default)]
pub(crate) struct Bindings(Mutex<Vec<Binding>>);

struct Binding {
    registry: CommandRegistry,
    commands: HashMap<CommandId, Command>,
}

impl Drop for Bindings {
    fn drop(&mut self) {
        for binding in self.0.get_mut() {
            for id in binding.commands.keys() {
                binding.registry.unregister(id.as_str());
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Argument {
    Text(String),
    Sound { sound: String },
    Board { board: String },
}

fn argument(invocation: &Invocation, what: &str) -> Result<String, CommandError> {
    let expected = || invocation.invalid_args(format!("expected the id or name of a {what}"));
    match serde_json::from_value(invocation.args.clone()).map_err(|_| expected())? {
        Argument::Text(text) => Ok(text),
        Argument::Sound { sound } if what == "sound" => Ok(sound),
        Argument::Board { board } if what == "board" => Ok(board),
        _ => Err(expected()),
    }
}

/// Finds an item by id, or else by name.
fn find<'a, T: 'a>(
    items: impl Iterator<Item = (&'a str, &'a str, &'a T)> + Clone,
    wanted: &str,
) -> Option<&'a T> {
    let by_id = items.clone().find(|(id, _, _)| *id == wanted);
    let same_name = |name: &str| name.to_lowercase() == wanted.to_lowercase();
    by_id
        .or_else(|| items.clone().find(|(_, name, _)| same_name(name)))
        .map(|(_, _, item)| item)
}

impl Soundboard {
    /// Adds the [commands](crate::commands) to a registry, and keeps them in line with the library
    /// until the soundboard is dropped, which removes them.
    ///
    /// The shortcut of a sound is shown in its command's subtitle but is not its default shortcut:
    /// [`Self::shortcuts`] handles it, because modes need the release too.
    pub fn register_commands(&self, registry: &CommandRegistry) {
        let mut bindings = self.inner.bindings.0.lock();
        let mut binding = Binding {
            registry: registry.clone(),
            commands: HashMap::new(),
        };
        self.sync(&mut binding);
        bindings.push(binding);
    }

    pub(crate) fn sync_commands(&self) {
        for binding in self.inner.bindings.0.lock().iter_mut() {
            self.sync(binding);
        }
    }

    /// Registers what is new or different and unregisters what is gone.
    fn sync(&self, binding: &mut Binding) {
        let mut stale = std::mem::take(&mut binding.commands);
        for (command, action) in self.commands() {
            let id = command.id.clone();
            if stale.remove(&id).as_ref() != Some(&command) {
                let handler = handler(Arc::downgrade(&self.inner), action);
                binding.registry.register(command.clone(), handler);
            }
            binding.commands.insert(id, command);
        }
        for id in stale.keys() {
            binding.registry.unregister(id.as_str());
        }
    }

    fn commands(&self) -> Vec<(Command, Action)> {
        let command = |id: &str, title: &str, words: &[&str]| {
            Command::new(id, title)
                .with_icon(icon_of(id))
                .with_category(category::SOUNDBOARD)
                .with_keywords(["soundboard"].iter().chain(words).copied())
        };
        // For macros and the command line; the palette has a command per sound and board.
        let needy = |id: &str, title: &str, what: &str, words: &[&str]| {
            command(id, title, words)
                .with_subtitle(format!("Needs the id or name of a {what}"))
                .with_needed_args()
        };
        let mut commands = vec![
            (
                needy("soundboard.play", "Play a Sound", "sound", &["sound"]),
                Action::Play,
            ),
            (
                needy("soundboard.press", "Hold a Sound", "sound", &["sound"]),
                Action::Press,
            ),
            (
                needy(
                    "soundboard.release",
                    "Let Go of a Sound",
                    "sound",
                    &["sound"],
                ),
                Action::Release,
            ),
            (
                needy("soundboard.stop", "Stop a Sound", "sound", &["sound"]),
                Action::Stop,
            ),
            (
                command(
                    "soundboard.stop_all",
                    "Stop All Sounds",
                    &["silence", "panic", "mute"],
                ),
                Action::StopAll,
            ),
            (
                command("soundboard.pause", "Pause All Sounds", &[]),
                Action::Pause,
            ),
            (
                command("soundboard.resume", "Resume All Sounds", &["continue"]),
                Action::Resume,
            ),
            (
                command(
                    "soundboard.toggle_pause",
                    "Pause or Resume Sounds",
                    &["continue"],
                ),
                Action::TogglePause,
            ),
            (
                command(
                    "soundboard.board.next",
                    "Next Board of the Soundboard",
                    &["page"],
                ),
                Action::Step(1),
            ),
            (
                command(
                    "soundboard.board.previous",
                    "Previous Board of the Soundboard",
                    &["page"],
                ),
                Action::Step(-1),
            ),
            (
                needy(
                    "soundboard.board.open",
                    "Open a Board of the Soundboard",
                    "board",
                    &["page"],
                ),
                Action::OpenBoard,
            ),
        ];
        self.library(|library| {
            for (board, sound) in library.sounds() {
                let subtitle = match sound.shortcut {
                    Some(shortcut) => {
                        let keys = shortcut.display_for(deck_core::platform::Platform::current());
                        format!("{} · {keys}", board.name)
                    }
                    None => board.name.clone(),
                };
                let id = format!("soundboard.play.{}", sound.id);
                let mut command = Command::new(id, &sound.name)
                    .with_icon("music")
                    .with_category(category::SOUNDBOARD)
                    .with_subtitle(subtitle)
                    .with_keywords(sound.tags.iter().map(String::as_str).chain(["sound"]));
                if let Some(SoundIcon::Icon(icon)) = &sound.icon {
                    command = command.with_icon(icon);
                }
                commands.push((command, Action::PlayThis(sound.id.clone())));
            }
            for board in library.boards() {
                let id = format!("soundboard.board.open.{}", board.id);
                let mut command = Command::new(id, format!("Open Board {}", board.name))
                    .with_icon("layout-grid")
                    .with_category(category::SOUNDBOARD)
                    .with_keywords(["soundboard", "page"]);
                if let Some(SoundIcon::Icon(icon)) = &board.icon {
                    command = command.with_icon(icon);
                }
                commands.push((command, Action::OpenThis(board.id.clone())));
            }
        });
        // An id edited by hand can be anything; such a sound still works everywhere else.
        commands.retain(|(command, _)| command.id.is_well_formed());
        commands
    }

    fn run(&self, action: &Action, invocation: &Invocation) -> Result<(), CommandError> {
        let sound = || {
            let wanted = argument(invocation, "sound")?;
            let items = |library: &crate::Library| {
                let sounds = library
                    .sounds()
                    .map(|(_, s)| (s.id.as_str(), &*s.name, &s.id));
                find(sounds, &wanted).cloned()
            };
            self.library(items)
                .ok_or_else(|| invocation.invalid_args(format!("there is no sound {wanted:?}")))
        };
        match action {
            Action::Play => {
                self.trigger(&sound()?).map_err(CommandError::failed)?;
            }
            Action::PlayThis(id) => {
                self.trigger(id).map_err(CommandError::failed)?;
            }
            Action::Press => {
                self.press(&sound()?).map_err(CommandError::failed)?;
            }
            Action::Release => {
                self.release(&sound()?);
            }
            Action::Stop => {
                self.player().stop_sound(&sound()?);
            }
            Action::StopAll => {
                self.stop_all();
            }
            Action::Pause => {
                self.player().pause_all();
            }
            Action::Resume => {
                self.player().resume_all();
            }
            Action::TogglePause => {
                if self.player().pause_all() == 0 {
                    self.player().resume_all();
                }
            }
            Action::Step(steps) => {
                self.step_board(*steps).map_err(CommandError::failed)?;
            }
            Action::OpenThis(id) => self.open_board(id).map_err(CommandError::failed)?,
            Action::OpenBoard => {
                let wanted = argument(invocation, "board")?;
                let board = self.library(|library| {
                    let boards = library.boards().iter();
                    find(boards.map(|b| (b.id.as_str(), &*b.name, &b.id)), &wanted).cloned()
                });
                let board = board.ok_or_else(|| {
                    invocation.invalid_args(format!("there is no board {wanted:?}"))
                })?;
                self.open_board(&board).map_err(CommandError::failed)?;
            }
        }
        Ok(())
    }
}

/// The icon of a command that is not about one sound or board.
fn icon_of(id: &str) -> &'static str {
    match id {
        "soundboard.play" | "soundboard.resume" | "soundboard.toggle_pause" => "play",
        "soundboard.press" => "pointer",
        "soundboard.pause" => "pause",
        "soundboard.release" | "soundboard.stop" | "soundboard.stop_all" => "square",
        "soundboard.board.next" => "arrow-right",
        "soundboard.board.previous" => "arrow-left",
        _ => "layout-grid",
    }
}

enum Action {
    Play,
    PlayThis(SoundId),
    Press,
    Release,
    Stop,
    StopAll,
    Pause,
    Resume,
    TogglePause,
    Step(isize),
    OpenBoard,
    OpenThis(BoardId),
}

// Weak, so that a registry does not keep the soundboard playing.
fn handler(soundboard: Weak<Inner>, action: Action) -> CommandHandler {
    Arc::new(move |invocation| match soundboard.upgrade() {
        Some(inner) => Soundboard { inner }.run(&action, invocation),
        None => Err(CommandError::failed("the soundboard is closed")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Target;
    use crate::testing::constant_wav;
    use crate::{Library, PlayMode, Player, PlayerConfig, SoundboardSettings};
    use deck_core::prelude::Paths;
    use serde_json::json;

    #[test]
    fn commands_follow_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        // Nothing is rendered here, so do not wait for it either.
        let player = Player::new(PlayerConfig {
            stall_timeout: None,
            ..PlayerConfig::default()
        });
        let library = Library::open(&paths).unwrap();
        let soundboard = Soundboard::new(library, player.unwrap(), SoundboardSettings::default());
        let _monitor = soundboard.player().renderer(Target::Monitor);
        let registry = CommandRegistry::new();
        soundboard.register_commands(&registry);
        let fixed = registry.list().len();

        let board = soundboard.library(|l| l.current_board().id.clone());
        let file = constant_wav(dir.path(), "Air Horn.wav", 0.5, 48_000);
        let sound = soundboard.import_files(&board, [file]).remove(0).unwrap();
        assert_eq!(registry.list().len(), fixed + 1);
        let id = format!("soundboard.play.{sound}");
        assert_eq!(registry.get(&id).unwrap().title, "Air Horn");
        let changes = registry.subscribe();
        soundboard
            .edit_library(|l| {
                l.update_sound(&sound, |s| {
                    s.name = "Horn".into();
                    s.mode = PlayMode::Toggle;
                })
            })
            .unwrap();
        assert_eq!(registry.get(&id).unwrap().title, "Horn");
        // Only that one was registered again.
        assert_eq!(changes.drain().count(), 1);

        // The desktop lists shortcuts by the title alone, where a bare "Next Board" says little.
        for id in ["next", "previous", "open"] {
            let command = registry.get(&CommandId::new(format!("soundboard.board.{id}")));
            assert!(command.unwrap().title.contains("Soundboard"), "{id}");
        }

        // What cannot run without arguments says so.
        for command in registry.list() {
            let result = registry.invoke(&Invocation::new(command.id.clone()));
            let refused = matches!(result, Err(CommandError::InvalidArgs { .. }));
            assert_eq!(refused, command.needs_args, "{}", command.id);
        }
        soundboard.stop_all();

        let playing = || soundboard.player().voices().len();
        let run =
            |id: &str, args: serde_json::Value| registry.invoke(&Invocation::with_args(id, args));
        run(&id, json!(null)).unwrap();
        assert_eq!(playing(), 1);
        run("soundboard.play", json!(sound.as_str())).unwrap();
        assert_eq!(playing(), 0);
        run("soundboard.play", json!({"sound": "horn"})).unwrap();
        run("soundboard.toggle_pause", json!(null)).unwrap();
        assert!(soundboard.player().voices()[0].paused);
        run("soundboard.toggle_pause", json!(null)).unwrap();
        assert!(!soundboard.player().voices()[0].paused);
        run("soundboard.stop_all", json!(null)).unwrap();
        assert_eq!(playing(), 0);
        for args in [json!(null), json!("nope"), json!({"board": "x"})] {
            assert!(matches!(
                run("soundboard.play", args),
                Err(CommandError::InvalidArgs { .. })
            ));
        }

        let second = soundboard.edit_library(|l| l.add_board("Two")).unwrap();
        let current = || soundboard.library(|l| l.current_board().id.clone());
        run("soundboard.board.next", json!(null)).unwrap();
        assert_eq!(current(), second);
        run("soundboard.board.open", json!(board.as_str())).unwrap();
        assert_eq!(current(), board);
        run(&format!("soundboard.board.open.{second}"), json!(null)).unwrap();
        assert_eq!(current(), second);

        soundboard.edit_library(|l| l.remove_board(&board)).unwrap();
        assert!(registry.get(&id).is_none());
        assert_eq!(registry.list().len(), fixed);
        drop(soundboard);
        assert!(registry.list().is_empty());
    }
}
