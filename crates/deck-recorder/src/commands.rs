//! The commands of the recorder.
//!
//! | Command | Arguments | Does |
//! |---|---|---|
//! | `recorder.start`, `recorder.stop`, `recorder.toggle` | | Starts and stops a recording |
//! | `recorder.pause` | | Pauses or resumes it |
//! | `recorder.mark` | `{"label": "..."}` or none | Sets a mark |
//! | `recorder.save_replay` | `{"seconds": 30}` or none | Saves the end of the replay buffer |
//! | `recorder.toggle_replay` | | Turns instant replay on and off |
//! | `scene.switch` | `{"scene": "id or name", "transition_ms": 300}` or none | Goes to that scene, or to the next one |
//! | `scene.switch.<id>` | | One command per scene, for the palette and shortcuts |

use crate::error::RecorderError;
use crate::events::Phase;
use crate::recorder::{RecorderHandle, StartOptions};
use crate::scene::{SceneCollection, SceneId};
use deck_core::command::{Command, CommandError, CommandId, CommandRegistry, Invocation};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const START: &str = "recorder.start";
const STOP: &str = "recorder.stop";
const TOGGLE: &str = "recorder.toggle";
const PAUSE: &str = "recorder.pause";
const MARK: &str = "recorder.mark";
const SAVE_REPLAY: &str = "recorder.save_replay";
const TOGGLE_REPLAY: &str = "recorder.toggle_replay";
const SWITCH: &str = "scene.switch";
const CATEGORY: &str = "Recorder";

/// The registries that have a command for every scene, and the commands each of them has.
#[derive(Default)]
pub(crate) struct Bindings(Mutex<Vec<(CommandRegistry, HashMap<CommandId, Command>)>>);

impl Bindings {
    /// Lets the registries go. Their commands stay, and fail.
    pub fn clear(&self) {
        self.0.lock().clear();
    }
}

#[derive(Deserialize)]
struct MarkArgs {
    label: Option<String>,
}

#[derive(Deserialize)]
struct ReplayArgs {
    seconds: Option<u64>,
}

#[derive(Deserialize)]
struct SwitchArgs {
    scene: String,
    transition_ms: Option<u64>,
}

fn command(id: &str, title: &str, keywords: &[&str], icon: &str) -> Command {
    Command::new(id, title)
        .with_category(CATEGORY)
        .with_keywords(keywords.iter().copied())
        .with_icon(icon)
}

/// The commands that switch to one scene.
fn scene_commands(scenes: &SceneCollection) -> impl Iterator<Item = (Command, SceneId)> {
    let commands = scenes.scenes.iter().map(|scene| {
        let title = format!("Switch to {}", scene.name);
        let words = ["scene", "transition"];
        let command = command(&format!("{SWITCH}.{}", scene.id), &title, &words, "layers");
        (command, scene.id.clone())
    });
    // An id edited by hand can be anything; such a scene still works everywhere else.
    commands.filter(|(command, _)| command.id.is_well_formed())
}

impl RecorderHandle {
    /// Adds the recorder's [commands](crate::commands) to a registry. The one for each scene follows
    /// the collection from then on.
    pub fn register_commands(&self, registry: &CommandRegistry) {
        self.register_fixed(registry);
        let bindings = &self.bindings().0;
        let mut bindings = bindings.lock();
        bindings.push((registry.clone(), HashMap::new()));
        drop(bindings);
        self.sync_commands();
    }

    /// Registers the commands of scenes that are new or renamed, and removes those of scenes that are
    /// gone.
    pub(crate) fn sync_commands(&self) {
        // The scenes are read inside the lock, so that the last change wins.
        let mut bindings = self.bindings().0.lock();
        let scenes = self.scenes();
        for (registry, known) in bindings.iter_mut() {
            let mut stale = std::mem::take(known);
            for (command, scene) in scene_commands(&scenes) {
                let id = command.id.clone();
                if stale.remove(&id).as_ref() != Some(&command) {
                    let handle = self.clone();
                    let run = move |_: &Invocation| {
                        let switched = handle.switch_scene(scene.as_str(), None);
                        switched.map(drop).map_err(CommandError::failed)
                    };
                    registry.register(command.clone(), Arc::new(run));
                }
                known.insert(id, command);
            }
            for id in stale.keys() {
                registry.unregister(id.as_str());
            }
        }
    }

    fn register_fixed(&self, registry: &CommandRegistry) {
        let add = |command: Command, run: fn(&Self, &Invocation) -> Result<(), CommandError>| {
            let handle = self.clone();
            registry.register(
                command,
                Arc::new(move |invocation| run(&handle, invocation)),
            );
        };
        add(
            command(START, "Start Recording", &["capture", "record"], "circle"),
            |handle, _| {
                if handle.is_recording() {
                    return Err(CommandError::failed(RecorderError::AlreadyRecording));
                }
                drop(handle.start(StartOptions::default()));
                Ok(())
            },
        );
        let words = ["capture", "record", "end"];
        add(
            command(STOP, "Stop Recording", &words, "square"),
            |handle, _| {
                handle.needs_recording()?;
                drop(handle.stop());
                Ok(())
            },
        );
        add(
            command(TOGGLE, "Toggle Recording", &["capture", "record"], "circle"),
            |handle, _| {
                handle.toggle();
                Ok(())
            },
        );
        add(
            command(PAUSE, "Pause or Resume Recording", &["continue"], "pause"),
            |handle, _| {
                handle.needs_recording()?;
                drop(handle.toggle_pause());
                Ok(())
            },
        );
        add(
            command(MARK, "Set a Mark", &["chapter", "bookmark"], "bookmark"),
            |handle, invocation| {
                let args: Option<MarkArgs> = invocation.parse_args()?;
                if !handle.state().replay.active {
                    handle.needs_recording()?;
                }
                drop(handle.mark(args.and_then(|args| args.label)));
                Ok(())
            },
        );
        let words = ["clip", "instant replay"];
        add(
            command(SAVE_REPLAY, "Save Replay", &words, "rotate-ccw-clock"),
            |handle, invocation| {
                let args: Option<ReplayArgs> = invocation.parse_args()?;
                if !handle.state().replay.active {
                    return Err(CommandError::failed(RecorderError::ReplayOff));
                }
                let seconds = args.and_then(|args| args.seconds);
                drop(handle.save_replay(seconds.map(Duration::from_secs)));
                Ok(())
            },
        );
        let words = ["clip", "buffer"];
        add(
            command(
                TOGGLE_REPLAY,
                "Toggle Instant Replay",
                &words,
                "rotate-ccw-clock",
            ),
            |handle, _| {
                match handle.state().replay.active {
                    true => drop(handle.stop_replay()),
                    false => drop(handle.start_replay()),
                }
                Ok(())
            },
        );
        let words = ["switch scene", "transition"];
        add(
            command(SWITCH, "Next Scene", &words, "layers"),
            |handle, invocation| {
                let args: Option<SwitchArgs> = invocation.parse_args()?;
                let Some(SwitchArgs {
                    scene,
                    transition_ms,
                }) = args
                else {
                    handle.next_scene();
                    return Ok(());
                };
                let transition = transition_ms.map(Duration::from_millis);
                handle
                    .switch_scene(&scene, transition)
                    .map_err(CommandError::failed)?;
                Ok(())
            },
        );
    }

    fn needs_recording(&self) -> Result<(), CommandError> {
        match self.state().phase {
            Phase::Idle => Err(CommandError::failed(RecorderError::NotRecording)),
            _ => Ok(()),
        }
    }
}
