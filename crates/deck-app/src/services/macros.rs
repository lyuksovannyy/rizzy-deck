//! Macros: the engine, the library, and the shortcuts that run them.
//!
//! The Macros page edits the library ([`Macros::save`], [`Macros::delete`]) and shows what runs
//! ([`Macros::engine`]). Triggers are registered as global shortcuts of the owner "macros" and
//! follow every change.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::shortcuts::{OwnedShortcut, ShortcutOwner};
use super::state::{ServiceError, ServiceId, Slot};
use super::{Input, Lifecycle, Notifier, Routing, STOP_LIMIT, Shortcuts};
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandError, CommandRegistry, Invocation};
use deck_core::flume::{self, Receiver, Selector};
use deck_core::keys::{Key, MouseButton};
use deck_core::paths::Paths;
use deck_core::shortcut::Trigger;
use deck_hotkeys::{HotkeyState, RawEvent};
use deck_input::{DisplaySelector, InputError, InputSimulator, Position};
use deck_macros::{
    ActionError, EngineError, FocusedApp, ImportReport, InputSink, LibraryError, Macro,
    MacroEngine, MacroEvent, MacroHost, MacroId, MacroLibrary, MicMute, MicRules, RawInput,
    RunningProgram, TriggerMode,
};
use deck_palette::open::Opener;
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long running macros get for their release actions when the application quits.
const WIND_DOWN: Duration = Duration::from_secs(2);
/// What the commands that run one macro start with.
const RUN_PREFIX: &str = "macros.run";
/// What the id of a macro that is only tried out ends with.
const TRIAL_SUFFIX: &str = "--trial";

/// Why a macro could not be changed or run.
#[derive(Debug, thiserror::Error)]
pub enum MacroServiceError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The file could not be written or read.
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// The folder of pushie could not be read.
    #[error(transparent)]
    Import(#[from] deck_macros::pushie::PushieError),
    /// The engine refused.
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// What macros need from the computer that no other service has.
pub trait MacroSystem: Send + Sync {
    /// [`MacroHost::run_program`]
    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError>;
    /// [`InputSink::display_size`]
    fn display_size(&self) -> Result<(u32, u32), ActionError>;
}

/// The real one.
pub(super) struct ThisComputer;

impl MacroSystem for ThisComputer {
    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError> {
        deck_macros::process::spawn(program, args)
    }

    fn display_size(&self) -> Result<(u32, u32), ActionError> {
        let displays = deck_input::displays().map_err(ActionError::failed)?;
        let primary = displays
            .iter()
            .find(|display| display.primary)
            .or(displays.first())
            .ok_or_else(|| ActionError::failed(InputError::NoDisplay))?;
        // The pixels in which `move_to` counts.
        Ok((primary.rect.width as u32, primary.rect.height as u32))
    }
}

#[derive(Clone)]
struct Parts {
    engine: Arc<MacroEngine>,
    library: Arc<MacroLibrary>,
    changed: flume::Sender<()>,
}

/// The macro service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Macros {
    slot: Slot<Parts>,
    diagnostics: Diagnostics,
    changes: Bus<()>,
}

impl Macros {
    pub(super) fn new(diagnostics: &Diagnostics, states: &Bus<ServiceId>) -> Self {
        Self {
            slot: Slot::new(ServiceId::Macros, states.clone()),
            diagnostics: diagnostics.clone(),
            changes: Bus::new(),
        }
    }

    #[expect(clippy::too_many_arguments, reason = "it connects this many services")]
    pub(super) fn start(
        &self,
        system: &Arc<dyn MacroSystem>,
        paths: &Paths,
        input: &Input,
        opener: Arc<dyn Opener>,
        routing: &Routing,
        shortcuts: &Shortcuts,
        commands: &CommandRegistry,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        let library = match MacroLibrary::open(paths) {
            Ok(library) => Arc::new(library),
            Err(error) => {
                let error = ServiceError::unavailable(ServiceId::Macros, error).with_fix(
                    "Check that this folder can be read and written, then start rizzy-deck again.",
                );
                self.diagnostics.report_failure(&error);
                self.slot.failed(error);
                return;
            }
        };
        let host = Host {
            commands: commands.clone(),
            input: input.clone(),
            routing: routing.clone(),
            opener,
            system: system.clone(),
        };
        let sink = Keyboard {
            input: input.clone(),
            system: system.clone(),
        };
        let engine = Arc::new(MacroEngine::new(Arc::new(sink), Arc::new(host)));
        let events = engine.subscribe();
        self.load(&library, &engine);
        register_commands(&engine, commands);

        let owner = shortcuts.owner("macros");
        register_triggers(&owner, &engine.macros());
        let (changed, changes) = flume::bounded(1);
        let parts = Parts {
            engine: engine.clone(),
            library,
            changed,
        };
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let (commands, notifier) = (commands.clone(), notifier.clone());
        let worker = std::thread::Builder::new()
            .name("macros".into())
            .spawn(move || {
                enum Next {
                    Shortcut(super::ShortcutEvent),
                    Event(MacroEvent),
                    Changed,
                    End,
                }
                loop {
                    let next = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(owner.events(), |event| {
                            event.map_or(Next::End, Next::Shortcut)
                        })
                        .recv(&events, |event| event.map_or(Next::End, Next::Event))
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |()| Next::Changed)
                        })
                        .wait();
                    match next {
                        Next::Shortcut(event) if event.pressed => {
                            if let Err(error) = engine.activate(&event.id) {
                                notifier.error("The macro did not run", error);
                            }
                        }
                        Next::Shortcut(event) => engine.deactivate(&event.id),
                        Next::Event(MacroEvent::Finished { id, .. }) if is_trial(&id) => {
                            engine.remove(id.as_str());
                        }
                        // Whoever tries it out shows this at the action.
                        Next::Event(event) if is_trial(event.id()) => {}
                        Next::Event(MacroEvent::Error { id, error, .. }) => {
                            let name = engine.get(id.as_str()).map(|found| found.name.clone());
                            let name = name.unwrap_or_else(|| id.to_string());
                            notifier.warning(format!("Macro \"{name}\""), error.to_string());
                        }
                        Next::Event(_) => {}
                        Next::Changed => {
                            register_triggers(&owner, &engine.macros());
                            register_commands(&engine, &commands);
                            this.changes.publish(());
                        }
                        Next::End => break,
                    }
                }
                // Before the simulator goes: keys that macros hold come up here.
                engine.stop_all();
                if !engine.wait_idle(WIND_DOWN) {
                    engine.cancel_all();
                }
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Macros, STOP_LIMIT, move || {
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the macro thread panicked");
            }
            this.slot.stop();
        });
        let _ = self.slot.ready(parts);
    }

    fn load(&self, library: &MacroLibrary, engine: &MacroEngine) {
        let mut problems = Vec::new();
        match library.load() {
            Ok(loaded) => {
                engine.set_macros(loaded.macros);
                problems.extend(loaded.errors.iter().map(ToString::to_string));
            }
            Err(error) => problems.push(error.to_string()),
        }
        let problems = problems.into_iter().enumerate().map(|(index, problem)| {
            Diagnostic::warning(ServiceId::Macros, format!("file:{index}"), problem)
        });
        (self.diagnostics).replace(ServiceId::Macros, "file:", problems.collect());
    }

    /// The engine: run, stop, what is active, its events. Change macros through this service
    /// instead, which also writes the file and follows with the shortcuts. Do not keep the engine
    /// for longer than a call or a view.
    pub fn engine(&self) -> Result<Arc<MacroEngine>, ServiceError> {
        Ok(self.slot.get()?.engine)
    }

    /// Every macro, by name.
    pub fn list(&self) -> Vec<Arc<Macro>> {
        let mut macros = self
            .engine()
            .map(|engine| saved(&engine))
            .unwrap_or_default();
        macros.sort_by_key(|found| found.name.to_lowercase());
        macros
    }

    /// Saves a new or changed macro. Its shortcut follows at once; a running one is stopped.
    pub fn save(&self, changed: Macro) -> Result<(), MacroServiceError> {
        let parts = self.slot.get()?;
        parts.library.save(&changed)?;
        parts.engine.insert(changed);
        parts.announce();
        Ok(())
    }

    /// Runs a macro once without saving it: the press actions, then the release actions if its mode
    /// has them, whatever the focused application is. Follow it with [`MacroEngine::subscribe`]
    /// under the id returned, by which [`MacroEngine::stop`] also ends it.
    pub fn try_out(&self, draft: &Macro) -> Result<MacroId, MacroServiceError> {
        let engine = self.engine()?;
        let mut trial = draft.clone();
        trial.id = MacroId::new(format!("{}{TRIAL_SUFFIX}", draft.id));
        trial.trigger.shortcut = None;
        if !trial.trigger.mode.has_release_phase() {
            trial.release.clear();
        }
        // Started by hand, this mode goes through once and ends.
        trial.trigger.mode = TriggerMode::Hold { repeat: false };
        let id = trial.id.clone();
        engine.insert(trial);
        engine.run(id.as_str())?;
        Ok(id)
    }

    /// Deletes a macro. False if there is none with this id.
    pub fn delete(&self, id: &MacroId) -> Result<bool, MacroServiceError> {
        let parts = self.slot.get()?;
        let deleted = parts.library.delete(id)?;
        parts.engine.remove(id.as_str());
        parts.announce();
        Ok(deleted)
    }

    /// Imports the macros of pushie from its folder ([`deck_macros::pushie::default_dir`]).
    /// Reads and writes many files, so not on the main thread.
    pub fn import_pushie(&self, folder: &Path) -> Result<ImportReport, MacroServiceError> {
        let parts = self.slot.get()?;
        let report = parts.library.import_pushie(folder)?;
        for (imported, _) in &report.imported {
            parts.engine.insert(imported.clone());
        }
        parts.announce();
        Ok(report)
    }

    /// A message after every change of [`Self::list`].
    pub fn subscribe(&self) -> Receiver<()> {
        self.changes.subscribe()
    }
}

impl Parts {
    fn announce(&self) {
        // When it is full, the thread is about to look anyway.
        let _ = self.changed.try_send(());
    }
}

fn is_trial(id: &MacroId) -> bool {
    id.as_str().ends_with(TRIAL_SUFFIX)
}

/// The macros of the library, without those that are only tried out.
fn saved(engine: &MacroEngine) -> Vec<Arc<Macro>> {
    let mut macros = engine.macros();
    macros.retain(|found| !is_trial(&found.id));
    macros
}

fn register_triggers(owner: &ShortcutOwner, macros: &[Arc<Macro>]) {
    let passed_on = macros.iter().filter(|found| found.trigger.pass_through);
    owner.set_pass_through(passed_on.map(|found| found.id.to_string()).collect());
    owner.replace_all(triggers(macros));
}

fn triggers(macros: &[Arc<Macro>]) -> Vec<OwnedShortcut> {
    macros
        .iter()
        .filter(|found| found.enabled)
        .filter_map(|found| {
            Some(OwnedShortcut {
                id: found.id.to_string(),
                shortcut: found.trigger.shortcut?,
                description: format!("Macro: {}", found.name),
            })
        })
        .collect()
}

/// The arguments of "macros.run".
#[derive(Deserialize)]
struct Run {
    id: String,
}

/// One command per macro for the palette, and two that take care of all.
fn register_commands(engine: &Arc<MacroEngine>, commands: &CommandRegistry) {
    let failed = |error: EngineError| CommandError::failed(error);
    let macros = saved(engine);
    let wanted: Vec<String> = macros
        .iter()
        .map(|found| format!("{RUN_PREFIX}.{}", found.id))
        .collect();
    for command in commands.list() {
        let id = command.id.as_str();
        if id != RUN_PREFIX && command.id.is_under(RUN_PREFIX) && !wanted.iter().any(|w| w == id) {
            commands.unregister(id);
        }
    }
    for (found, command) in macros.iter().zip(wanted) {
        let entry = Command::new(command.as_str(), format!("Run {}", found.name))
            .with_subtitle(found.description.clone())
            .with_category("Macros")
            .with_icon("keyboard")
            .with_keywords(["macro"]);
        if commands.get(&command).as_ref() == Some(&entry) {
            continue;
        }
        let (engine, id) = (engine.clone(), found.id.clone());
        let run = move |_: &Invocation| engine.run(id.as_str()).map(drop).map_err(failed);
        commands.register(entry, Arc::new(run));
    }
    if commands.get("macros.stop_all").is_none() {
        let runner = engine.clone();
        commands.register(
            Command::new(RUN_PREFIX, "Run Macro by Id")
                .with_subtitle("Takes {\"id\": \"...\"}")
                .with_category("Macros")
                .with_icon("play"),
            Arc::new(move |invocation| {
                let run: Run = invocation.parse_args()?;
                runner.run(&run.id).map(drop).map_err(failed)
            }),
        );
        let engine = engine.clone();
        commands.register(
            Command::new("macros.stop_all", "Stop All Macros")
                .with_category("Macros")
                .with_icon("circle-stop"),
            Arc::new(move |_| {
                engine.stop_all();
                Ok(())
            }),
        );
    }
}

/// What a key or button of [`super::Shortcuts::raw_events`] is to the macro recorder. Its time is
/// `event.at`; mouse movement is not among these events.
pub fn raw_input(event: &RawEvent) -> RawInput {
    let down = event.state == HotkeyState::Pressed;
    match event.input {
        Trigger::Key(key) => RawInput::Key { key, down },
        Trigger::Mouse(button) => RawInput::Button { button, down },
    }
}

/// The input simulator as the engine wants it.
struct Keyboard {
    input: Input,
    system: Arc<dyn MacroSystem>,
}

impl Keyboard {
    fn run<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut dyn InputSimulator) -> Result<T, InputError> + Send + 'static,
    ) -> Result<T, ActionError> {
        self.input.simulate(action).map_err(ActionError::failed)
    }
}

impl InputSink for Keyboard {
    fn key(&self, key: Key, down: bool) -> Result<(), ActionError> {
        self.run(move |input| {
            if down {
                input.key_down(key)
            } else {
                input.key_up(key)
            }
        })
    }

    fn button(&self, button: MouseButton, down: bool) -> Result<(), ActionError> {
        self.run(move |input| {
            if down {
                input.button_down(button)
            } else {
                input.button_up(button)
            }
        })
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), ActionError> {
        let position = Position::Pixels {
            x: f64::from(x),
            y: f64::from(y),
        };
        self.run(move |input| input.move_abs(&DisplaySelector::Primary, position))
    }

    fn move_by(&self, dx: i32, dy: i32) -> Result<(), ActionError> {
        self.run(move |input| input.move_rel(dx, dy))
    }

    fn scroll(&self, dx: f64, dy: f64) -> Result<(), ActionError> {
        self.run(move |input| input.scroll(dx, dy))
    }

    fn text(&self, text: &str) -> Result<(), ActionError> {
        let text = text.to_owned();
        self.run(move |input| input.type_text(&text))
    }

    fn display_size(&self) -> Result<(u32, u32), ActionError> {
        self.system.display_size()
    }
}

/// What macros do besides pressing keys.
struct Host {
    commands: CommandRegistry,
    input: Input,
    routing: Routing,
    opener: Arc<dyn Opener>,
    system: Arc<dyn MacroSystem>,
}

impl MacroHost for Host {
    fn invoke(&self, invocation: &Invocation) -> Result<(), CommandError> {
        self.commands.invoke(invocation)
    }

    fn focused_app(&self) -> Result<Option<FocusedApp>, ActionError> {
        let window = self.input.focused_window().map_err(ActionError::failed)?;
        Ok(window.map(|window| {
            let executable = window.executable.as_ref().and_then(|path| path.file_name());
            FocusedApp {
                process: window
                    .process
                    .or_else(|| Some(executable?.to_string_lossy().into_owned()))
                    .unwrap_or_default(),
                app_id: window.app_id,
                title: window.title,
            }
        }))
    }

    fn mic_mute(&self, state: MicMute) -> Result<(), ActionError> {
        let muted = match state {
            MicMute::On => Some(true),
            MicMute::Off => Some(false),
            MicMute::Toggle => None,
        };
        let result = self.routing.mute_microphone(muted);
        result.map(drop).map_err(ActionError::failed)
    }

    fn mic_rules(&self, rules: &MicRules) -> Result<(), ActionError> {
        let (rules, level) = routing_rules(rules);
        let result = self.routing.apply_microphone_rules(&rules, level);
        result.map(drop).map_err(ActionError::failed)
    }

    fn set_clipboard(&self, text: &str) -> Result<(), ActionError> {
        self.input.copy(text).map_err(ActionError::failed)
    }

    fn open_url(&self, url: &str) -> Result<(), ActionError> {
        self.opener.open_url(url).map_err(ActionError::failed)
    }

    fn run_program(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<Box<dyn RunningProgram>, ActionError> {
        self.system.run_program(program, args)
    }
}

/// The rules in the form that the routing knows. Macros count the volume as a linear factor, as
/// pushie does.
fn routing_rules(rules: &MicRules) -> (deck_routing::MicRules, f32) {
    let items = rules.rules.iter().map(ToString::to_string);
    let level = deck_routing::linear_to_level(rules.volume as f32);
    (deck_routing::MicRules::new(items), level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_crates_read_microphone_rules_the_same_way() {
        for rules in [
            &["discord", "!all"][..],
            &["all", "!discord"],
            &["!obs"],
            &["!all"],
            &[],
        ] {
            let macros = MicRules::parse(rules, 1.0).unwrap();
            let (routing, level) = routing_rules(&macros);
            assert_eq!(level, 1.0);
            for app in ["Discord", "OBS", "Firefox"] {
                let binary = app.to_lowercase();
                assert_eq!(
                    routing.allows(app, &binary),
                    !macros.silences(app, &binary),
                    "{rules:?} for {app}"
                );
            }
        }
    }
}
