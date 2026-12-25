//! The soundpad: its library, its player, its shortcuts and commands.
//!
//! The sounds come out of two channels of the mixer; see [`super::Audio`].

use super::diagnostics::Diagnostics;
use super::shortcuts::OwnedShortcut;
use super::state::{ServiceError, ServiceId, Slot};
use super::{Audio, Lifecycle, Notifier, STOP_LIMIT, Shortcuts};
use deck_audio::EngineConfig;
use deck_core::bus::Bus;
use deck_core::command::CommandRegistry;
use deck_core::flume::{self, Selector};
use deck_core::paths::Paths;
use deck_core::settings::{Section as _, SettingsStore};
use deck_core::shortcut::Shortcut;
use deck_soundpad::{ShortcutAction, Soundpad as Pad, SoundpadSettings};
use std::collections::BTreeMap;

/// The soundpad service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Soundpad {
    slot: Slot<Pad>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

impl Soundpad {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self {
            slot: Slot::new(ServiceId::Soundpad, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }
    }

    /// Opens the library. Before the mixer starts, so that the mixer finds the player.
    pub(super) fn start(
        &self,
        paths: &Paths,
        audio: &Audio,
        shortcuts: &Shortcuts,
        commands: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        let changes = self.settings.subscribe();
        let rate = EngineConfig::default().format.sample_rate;
        let pad = match Pad::open(paths, self.settings.get(), rate) {
            Ok(pad) => pad,
            Err(error) => {
                let error = ServiceError::unavailable(ServiceId::Soundpad, error);
                self.diagnostics.report_failure(&error);
                self.slot.failed(error);
                return;
            }
        };
        audio.set_player(pad.player().clone());
        pad.register_commands(commands);
        let events = pad.subscribe();
        let owner = shortcuts.owner("soundpad");
        let mut bound = bindings(&pad);
        let mut held = BTreeMap::new();
        owner.replace_all(owned(&pad, &bound));
        if !self.slot.ready(pad.clone()) {
            return;
        }

        let (quit, ended) = flume::bounded::<()>(0);
        let settings = self.settings.clone();
        let notifier = notifier.clone();
        let worker = std::thread::Builder::new()
            .name("soundpad".into())
            .spawn(move || {
                enum Next {
                    Changed,
                    Settings(String),
                    Shortcut(super::ShortcutEvent),
                    End,
                }
                loop {
                    let next = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&events, |event| event.map_or(Next::End, |_| Next::Changed))
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |change| Next::Settings(change.section))
                        })
                        .recv(owner.events(), |event| {
                            event.map_or(Next::End, Next::Shortcut)
                        })
                        .wait();
                    match next {
                        Next::Changed => {
                            for _ in events.try_iter() {}
                            bound = bindings(&pad);
                            owner.replace_all(owned(&pad, &bound));
                        }
                        Next::Settings(section) if section == SoundpadSettings::NAME => {
                            pad.apply_settings(&settings.get());
                        }
                        Next::Settings(_) => {}
                        Next::Shortcut(event) => {
                            let bound = bound.get(&event.id).map(|(shortcut, _)| *shortcut);
                            let shortcut = if event.pressed {
                                held.extend(bound.map(|shortcut| (event.id, shortcut)));
                                bound
                            } else {
                                // The keys that went down, even if the sound has lost them since:
                                // it still waits for the release.
                                held.remove(&event.id).or(bound)
                            };
                            let Some(shortcut) = shortcut else {
                                continue;
                            };
                            if let Err(error) = pad.handle_shortcut(shortcut, event.pressed) {
                                notifier.error("The sound did not play", error);
                            }
                        }
                        Next::End => break,
                    }
                }
                pad.stop_all();
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Soundpad, STOP_LIMIT, move || {
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the soundpad thread panicked");
            }
            this.slot.stop();
        });
    }

    /// The soundpad of `deck-soundpad`: library, player, events. Everything there may be used,
    /// except for `register_commands`, `apply_settings`, `handle_shortcut` and `renderer`, which
    /// are taken care of.
    pub fn pad(&self) -> Result<Pad, ServiceError> {
        self.slot.get()
    }
}

/// The shortcuts of the soundpad, by an id that stays the same.
fn bindings(pad: &Pad) -> BTreeMap<String, (Shortcut, ShortcutAction)> {
    pad.shortcuts()
        .into_iter()
        .map(|(shortcut, action)| {
            let id = match &action {
                ShortcutAction::Sound(id) => format!("sound.{id}"),
                ShortcutAction::StopAll => "stop_all".to_owned(),
                ShortcutAction::NextBoard => "board.next".to_owned(),
                ShortcutAction::PreviousBoard => "board.previous".to_owned(),
            };
            (id, (shortcut, action))
        })
        .collect()
}

fn owned(pad: &Pad, bound: &BTreeMap<String, (Shortcut, ShortcutAction)>) -> Vec<OwnedShortcut> {
    bound
        .iter()
        .map(|(id, (shortcut, action))| {
            let description = match action {
                ShortcutAction::Sound(id) => pad.library(|library| {
                    let name = library.sound(id).map(|sound| sound.name.as_str());
                    format!("Play {}", name.unwrap_or("a sound"))
                }),
                ShortcutAction::StopAll => "Stop all sounds".to_owned(),
                ShortcutAction::NextBoard => "Next soundboard".to_owned(),
                ShortcutAction::PreviousBoard => "Previous soundboard".to_owned(),
            };
            OwnedShortcut {
                id: id.clone(),
                shortcut: *shortcut,
                description,
            }
        })
        .collect()
}
