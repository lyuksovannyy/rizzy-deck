//! Global shortcuts: one manager for the application.
//!
//! - **Commands.** Every command of the registry that has a shortcut ([`Keybindings`]) is
//!   registered with the system; pressing it invokes the command on the main thread. Changes of the
//!   settings and of the registry are followed.
//! - **Owners.** A feature with bindings that are not commands (a macro that runs while a key is
//!   held, push-to-talk) takes a [`ShortcutOwner`] and gets presses and releases.
//! - **Keys of the deck itself.** What a macro presses runs none of them; see
//!   [`deck_core::injected`]. [`Shortcuts::own_keys`] says what the app in front gets of it.
//! - **Recording.** [`Shortcuts::start_capture`] waits for the user to press keys anywhere.
//!
//! When two bindings want the same keys, commands go first, then the owners by name. The other one
//! is not registered and says so in [`Shortcuts::list`].

use super::diagnostics::{Diagnostic, Diagnostics};
use super::keybindings::{self, Binding, Bindings, Keybindings};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Factory, Lifecycle, Request, STOP_LIMIT};
use crate::commands::TOGGLE_PALETTE;
use deck_core::bus::Bus;
use deck_core::command::{Command, CommandId, CommandRegistry, Invocation};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::injected::{KeyEffect, OwnInput};
use deck_core::keys::Modifiers;
use deck_core::platform::Platform;
use deck_core::settings::{Section, SettingsError, SettingsStore};
use deck_core::shortcut::{InvalidGlobalShortcut, Shortcut, share_out};
use deck_hotkeys::{
    BackendKind, BindingState, BindingStatus, CaptureOptions, HotkeyError, HotkeyEvent,
    HotkeyManager, HotkeySpec, HotkeyState, HotkeyStatus, MoreModifiers, RawEvent,
};
use deck_palette::PaletteSettings;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long changes must rest before the system hears of them, so that a list of commands that is
/// built up one by one is registered once.
const SETTLE: Duration = Duration::from_millis(50);

/// How long after the deck has pressed a key our windows may still get it.
const OWN_KEYS: Duration = Duration::from_millis(250);

/// What the shortcuts service needs from the system. [`HotkeyManager`] is the real one.
pub trait GlobalKeys: Send + Sync {
    /// [`HotkeyManager::replace_all`]
    fn replace_all(&self, specs: Vec<HotkeySpec>) -> Vec<(HotkeySpec, HotkeyError)>;
    /// [`HotkeyManager::events`]
    fn events(&self) -> Receiver<HotkeyEvent>;
    /// [`HotkeyManager::status`]
    fn status(&self) -> HotkeyStatus;
    /// [`HotkeyManager::status_changes`]
    fn status_changes(&self) -> Receiver<BindingStatus>;
    /// [`HotkeyManager::capture_with`]
    fn capture(
        &self,
        options: CaptureOptions,
        on_held: &mut dyn FnMut(Modifiers),
    ) -> Result<Shortcut, HotkeyError>;
    /// [`HotkeyManager::cancel_capture`]
    fn cancel_capture(&self);
    /// [`HotkeyManager::raw_events`]
    fn raw_events(&self) -> Result<Receiver<RawEvent>, HotkeyError>;
    /// [`HotkeyManager::open_desktop_settings`]
    fn open_desktop_settings(&self) -> Result<(), HotkeyError>;
    /// [`HotkeyManager::uses_of`]
    fn uses_of(&self, _shortcut: Shortcut) -> Vec<deck_hotkeys::KeyUse> {
        Vec::new()
    }
    /// [`HotkeyManager::desktop_id`]
    fn desktop_id(&self, _id: &str) -> Option<String> {
        None
    }
    /// [`deck_hotkeys::more_modifiers`]
    fn more_modifiers(&self) -> MoreModifiers {
        deck_hotkeys::more_modifiers()
    }
}

impl GlobalKeys for HotkeyManager {
    fn uses_of(&self, shortcut: Shortcut) -> Vec<deck_hotkeys::KeyUse> {
        self.uses_of(shortcut)
    }

    fn desktop_id(&self, id: &str) -> Option<String> {
        self.desktop_id(id)
    }

    fn more_modifiers(&self) -> MoreModifiers {
        self.more_modifiers()
    }

    fn replace_all(&self, specs: Vec<HotkeySpec>) -> Vec<(HotkeySpec, HotkeyError)> {
        self.replace_all(specs)
    }

    fn events(&self) -> Receiver<HotkeyEvent> {
        self.events()
    }

    fn status(&self) -> HotkeyStatus {
        self.status()
    }

    fn status_changes(&self) -> Receiver<BindingStatus> {
        self.status_changes()
    }

    fn capture(
        &self,
        options: CaptureOptions,
        on_held: &mut dyn FnMut(Modifiers),
    ) -> Result<Shortcut, HotkeyError> {
        self.capture_with(options, on_held)
    }

    fn cancel_capture(&self) {
        self.cancel_capture();
    }

    fn raw_events(&self) -> Result<Receiver<RawEvent>, HotkeyError> {
        self.raw_events()
    }

    fn open_desktop_settings(&self) -> Result<(), HotkeyError> {
        self.open_desktop_settings()
    }
}

/// Which binding: a command's, or one of an owner's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BindingId {
    /// The shortcut of a command.
    Command(CommandId),
    /// One that a feature takes care of itself.
    Owned {
        /// The name given to [`Shortcuts::owner`].
        owner: String,
        /// The owner's own name for it.
        id: String,
    },
}

/// The form in which the system knows it, which must stay the same between runs.
impl fmt::Display for BindingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(id) => write!(f, "command:{id}"),
            Self::Owned { owner, id } => write!(f, "{owner}:{id}"),
        }
    }
}

/// How a binding is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingHealth {
    /// The service does not run, or has not looked at it yet.
    Unknown,
    /// Another binding has the same keys and goes first.
    Conflict {
        /// What that one does.
        with: String,
    },
    /// The keys can never be a global shortcut here.
    Refused(String),
    /// The system knows it. The state, the backend that serves it and a reason to show are inside.
    System(BindingStatus),
}

impl BindingHealth {
    /// Whether pressing the keys works.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::System(status) if status.state == BindingState::Active)
    }

    /// What to tell the user about it; empty when there is nothing to say.
    pub fn text(&self) -> String {
        match self {
            Self::Unknown => String::new(),
            Self::Conflict { with } => format!("{with} already has these keys."),
            Self::Refused(reason) => reason.clone(),
            Self::System(status) => status.reason.clone(),
        }
    }
}

/// Why pressing the keys of a binding does nothing, by what helps against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingFailure {
    /// What is wrong, for the user.
    pub reason: String,
    /// What to do about it. May hold a command to copy.
    pub fix: String,
    /// Whether the keys can be set in the desktop's settings; see
    /// [`Shortcuts::open_desktop_settings`].
    pub desktop_settings: bool,
}

impl BindingFailure {
    /// Explains a binding in the state [`BindingState::Failed`], which is a part of `status`.
    pub fn of(binding: &BindingStatus, status: &HotkeyStatus) -> Self {
        let failed = (binding.attempts.iter()).find(|attempt| {
            attempt.backend == BackendKind::Portal && attempt.state == BindingState::Failed
        });
        let Some(failed) = failed else {
            return Self {
                reason: super::sentence(&binding.reason),
                fix: "Choose other keys.".to_owned(),
                desktop_settings: false,
            };
        };
        let (reason, rest) = match failed.message.split_once(". ") {
            Some((reason, rest)) => (format!("{reason}."), rest),
            None => (super::sentence(&failed.message), ""),
        };
        let portal = (status.backends.iter()).find(|it| it.backend == BackendKind::Portal);
        // Whether the desktop runs, but did not give out these keys. Other keys help then.
        let desktop_settings = portal.is_some_and(|portal| portal.available);
        let fix = match (desktop_settings, rest) {
            (true, "") => {
                "Set them in the desktop's shortcut settings. Or choose other keys.".to_owned()
            }
            (true, rest) => format!("{rest} Or choose other keys."),
            (false, "") => "Start Rizzy Deck again if this does not end by itself.".to_owned(),
            (false, rest) => rest.to_owned(),
        };
        Self {
            reason,
            fix,
            desktop_settings,
        }
    }
}

/// A global shortcut that is in use or wants to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingInfo {
    /// Which one.
    pub id: BindingId,
    /// What it does.
    pub title: String,
    /// The keys.
    pub shortcut: Shortcut,
    /// How it is doing.
    pub health: BindingHealth,
    /// How its further combinations are doing.
    pub combinations: Combinations,
}

/// How a binding does with [more modifiers](Shortcut::with_more_modifiers) held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Combinations {
    /// Whether it was asked to work with them, and this system can do that.
    pub is_on: bool,
    /// Those that run another binding of ours, with what that does.
    pub elsewhere: Vec<(Shortcut, String)>,
    /// Those that do not work, with the reason as the end of a sentence.
    pub missing: Vec<(Shortcut, String)>,
    /// What serves the binding, while it works.
    pub backend: Option<BackendKind>,
    /// Whether the desktop has all of them on one entry of its settings, as KDE does.
    pub is_one_entry: bool,
}

impl Combinations {
    /// What does not work: "Works, but not as Ctrl+F13: another program has it."
    pub fn problem(&self) -> Option<String> {
        let mut reasons: Vec<&String> = Vec::new();
        for (_, why) in &self.missing {
            if !reasons.contains(&why) {
                reasons.push(why);
            }
        }
        let mut text = String::new();
        for (index, why) in reasons.into_iter().enumerate() {
            let same = self.missing.iter().filter(|(_, other)| other == why);
            let (names, is_one) = shortcut_names(same.map(|(keys, _)| *keys));
            let why = match is_one {
                true => why.clone(),
                false => why.replace(" has it", " has them"),
            };
            text.push_str(match index {
                0 => "Works, but not as ",
                _ => " Nor as ",
            });
            text.push_str(&format!("{names}: {why}."));
        }
        (!text.is_empty()).then_some(text)
    }

    /// Which run something else of ours: "Ctrl+F13 runs \u{201c}Mute\u{201d} instead."
    pub fn others(&self) -> Option<String> {
        let mut titles = (self.elsewhere.iter().map(|(_, title)| title)).collect::<Vec<_>>();
        titles.sort();
        titles.dedup();
        let texts = titles.into_iter().map(|title| {
            let same = self.elsewhere.iter().filter(|(_, other)| other == title);
            let (names, is_one) = shortcut_names(same.map(|(keys, _)| *keys));
            let runs = if is_one { "runs" } else { "run" };
            format!("{names} {runs} \u{201c}{title}\u{201d} instead.")
        });
        let text = texts.collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    }
}

/// "Ctrl+F13", "Ctrl+F13 and Shift+F13", "Ctrl+F13, Shift+F13 and 5 more". Whether it is only one.
pub(crate) fn shortcut_names(keys: impl Iterator<Item = Shortcut>) -> (String, bool) {
    let names: Vec<String> = keys
        .map(|keys| keys.display_for(Platform::current()))
        .collect();
    let text = match names.as_slice() {
        [first, second, _, _, ..] => format!("{first}, {second} and {} more", names.len() - 2),
        [most @ .., last] if !most.is_empty() => format!("{} and {last}", most.join(", ")),
        names => names.concat(),
    };
    (text, names.len() == 1)
}

/// What to do when the keys are taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// Return [`BindError::Taken`].
    Refuse,
    /// Take them away from another command. Keys of an owner are never taken away.
    Replace,
}

/// Why a command did not get its shortcut.
#[derive(Debug, thiserror::Error)]
pub enum BindError {
    /// There is no such command.
    #[error("there is no command \"{0}\"")]
    UnknownCommand(CommandId),
    /// These keys cannot be a global shortcut.
    #[error(transparent)]
    Invalid(#[from] InvalidGlobalShortcut),
    /// Something else has them.
    #[error("{shortcut} already belongs to {title}")]
    Taken {
        /// The keys.
        shortcut: Shortcut,
        /// Who has them.
        by: BindingId,
        /// What that does.
        title: String,
    },
    /// The settings did not take it.
    #[error(transparent)]
    Settings(#[from] SettingsError),
}

/// Why no shortcut was recorded.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CaptureError {
    /// The service does not run. Record the keys in the window instead.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The user cancelled, it took too long, or the system does not let us watch the keyboard.
    #[error(transparent)]
    Hotkey(#[from] HotkeyError),
}

/// A shortcut of an owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedShortcut {
    /// The owner's name for it. Keep it the same between runs.
    pub id: String,
    /// The keys.
    pub shortcut: Shortcut,
    /// Whether it also works with [more modifiers](Shortcut::with_more_modifiers) held.
    pub more_modifiers: bool,
    /// What it does, for the user and the desktop's own list.
    pub description: String,
}

/// A press or a release of an [`OwnedShortcut`]. They strictly alternate for each id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutEvent {
    /// [`OwnedShortcut::id`]
    pub id: String,
    /// Whether it went down.
    pub pressed: bool,
    /// When. It may be read much later.
    pub at: Instant,
}

struct Owner {
    shortcuts: Vec<OwnedShortcut>,
    /// The ids whose keys the focused program should get, too.
    pass_through: BTreeSet<String>,
    events: Sender<ShortcutEvent>,
}

/// A binding that is wanted.
#[derive(Debug, Clone)]
struct Wanted {
    id: BindingId,
    title: String,
    shortcut: Shortcut,
    /// Whether it wants more modifiers.
    more: bool,
}

struct Inner {
    slot: Slot<Arc<dyn GlobalKeys>>,
    owners: Mutex<BTreeMap<String, Owner>>,
    /// The bindings that the system knows, with their keys, by the names that it has for them.
    bound: Mutex<BTreeMap<String, (Shortcut, Vec<Shortcut>)>>,
    /// The ones of them that are down.
    held: Mutex<BTreeSet<String>>,
    let_go: Condvar,
    /// The bindings that did not get to the system, and why.
    rejected: Mutex<BTreeMap<BindingId, BindingHealth>>,
    /// The binding whose keys were pressed last.
    last: Mutex<Option<(String, Instant)>>,
    /// The keys that carry out a binding right now; see [`in_force`].
    in_force: Mutex<BTreeMap<BindingId, Vec<Shortcut>>>,
    /// The combinations that other bindings of ours have, with what those do.
    elsewhere: Mutex<BTreeMap<BindingId, Vec<(Shortcut, String)>>>,
    combinations: Mutex<BTreeMap<BindingId, Combinations>>,
    /// The bindings that the system has taken or refused, with the keys that it was asked for.
    answered: Mutex<BTreeMap<BindingId, Shortcut>>,
    capture_problem: Mutex<Option<String>>,
    settings: SettingsStore,
    commands: CommandRegistry,
    requests: Sender<Request>,
    diagnostics: Diagnostics,
    wake: Sender<()>,
    woken: Receiver<()>,
    changes: Bus<()>,
    own: OwnInput,
}

/// A binding that keys belong to which the deck is to press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyUse {
    /// The binding.
    pub id: BindingId,
    /// What it does.
    pub title: String,
    /// What becomes of the keys.
    pub effect: KeyEffect,
    /// Whether they are all of its keys. Otherwise it has other modifiers.
    pub is_exact: bool,
}

/// The shortcuts service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Shortcuts(Arc<Inner>);

impl Shortcuts {
    pub(super) fn new(
        settings: &SettingsStore,
        commands: &CommandRegistry,
        requests: Sender<Request>,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
        own: &OwnInput,
    ) -> Self {
        let (wake, woken) = flume::bounded(1);
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Shortcuts, states.clone()),
            owners: Mutex::default(),
            bound: Mutex::default(),
            held: Mutex::default(),
            let_go: Condvar::new(),
            rejected: Mutex::default(),
            last: Mutex::default(),
            in_force: Mutex::default(),
            elsewhere: Mutex::default(),
            combinations: Mutex::default(),
            answered: Mutex::default(),
            capture_problem: Mutex::default(),
            settings: settings.clone(),
            commands: commands.clone(),
            requests,
            diagnostics: diagnostics.clone(),
            wake,
            woken,
            changes: Bus::new(),
            own: own.clone(),
        }))
    }

    /// Registers what is known by now and follows every change from then on. Call it after the
    /// owners have made theirs known: what is missing here is forgotten by the desktop, together
    /// with the keys that the user may have chosen for it there.
    pub(super) fn start(&self, open: &Factory<Arc<dyn GlobalKeys>>, lifecycle: &Lifecycle) {
        self.0.slot.starting();
        let keys = match open() {
            Ok(keys) => keys,
            Err(error) => {
                self.0.diagnostics.report_failure(&error);
                self.0.slot.failed(error);
                return;
            }
        };
        // Before the first shortcut, so that nothing is missed.
        let sources = Sources {
            events: keys.events(),
            statuses: keys.status_changes(),
            settings: self.0.settings.subscribe(),
            registry: self.0.commands.subscribe(),
        };
        self.apply(&*keys);
        // Owned by the slot alone from here on, so that stopping it gives the shortcuts back.
        if !self.0.slot.ready(keys) {
            return;
        }
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("shortcuts".into())
            .spawn(move || this.run(&sources, &ended));
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                let error = ServiceError::unavailable(ServiceId::Shortcuts, error);
                self.give_up(error);
                return;
            }
        };
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Shortcuts, STOP_LIMIT, move || {
            let keys = this.0.slot.stop();
            drop(quit);
            if worker.join().is_err() {
                log::error!("the shortcuts thread panicked");
            }
            // Nobody is told: this is the end, and the windows go before a message could reach them.
            lock(&this.0.in_force).clear();
            if let Some(keys) = keys {
                keys.cancel_capture();
            }
        });
    }

    /// Nothing will carry out a shortcut, although some may have been registered already.
    fn give_up(&self, error: ServiceError) {
        self.0.diagnostics.report_failure(&error);
        self.0.slot.failed(error);
        lock(&self.0.in_force).clear();
        self.0.changes.publish(());
    }

    fn run(&self, sources: &Sources, ended: &Receiver<()>) {
        enum Next {
            Event(HotkeyEvent),
            Status,
            Changed,
            Nothing,
            End,
        }
        let mut due = false;
        loop {
            let selector = Selector::new()
                .recv(ended, |_| Next::End)
                .recv(&sources.events, |event| {
                    event.map_or(Next::End, Next::Event)
                })
                .recv(&sources.statuses, |status| {
                    status.map_or(Next::End, |_| Next::Status)
                })
                .recv(&self.0.woken, |_| Next::Changed)
                .recv(&sources.registry, |change| {
                    change.map_or(Next::End, |_| Next::Changed)
                })
                .recv(&sources.settings, |change| match change {
                    Ok(change)
                        if change.section == Keybindings::NAME
                            || change.section == PaletteSettings::NAME =>
                    {
                        Next::Changed
                    }
                    Ok(_) => Next::Nothing,
                    Err(_) => Next::End,
                });
            let next = if due {
                match selector.wait_timeout(SETTLE) {
                    Ok(next) => next,
                    Err(_) => {
                        due = false;
                        if let Ok(keys) = self.0.slot.get() {
                            self.apply(&*keys);
                        }
                        continue;
                    }
                }
            } else {
                selector.wait()
            };
            match next {
                Next::Event(event) => self.dispatch(&event),
                Next::Status => {
                    for _ in sources.statuses.try_iter() {}
                    if let Ok(keys) = self.0.slot.get() {
                        self.review(&keys.status());
                    }
                }
                Next::Changed => due = true,
                Next::Nothing => {}
                Next::End => break,
            }
        }
    }

    /// The bindings that are wanted, in the order in which they get their keys.
    fn wanted(&self) -> Vec<Wanted> {
        let bindings = Bindings::load(&self.0.settings);
        let mut commands = self.0.commands.list_with_former();
        commands.retain(|command| !command.needs_args);
        commands.sort_by(|a, b| a.id.cmp(&b.id));
        let commands = commands.into_iter().filter_map(|command| {
            Some(Wanted {
                shortcut: bindings.of(&command)?,
                more: bindings.has_more_modifiers(command.id.as_str()),
                id: BindingId::Command(command.id),
                title: command.title,
            })
        });
        let owners = lock(&self.0.owners);
        let owned = owners.iter().flat_map(|(owner, owned)| {
            owned.shortcuts.iter().map(|shortcut| Wanted {
                id: BindingId::Owned {
                    owner: owner.clone(),
                    id: shortcut.id.clone(),
                },
                title: shortcut.description.clone(),
                shortcut: shortcut.shortcut,
                more: shortcut.more_modifiers,
            })
        });
        commands.chain(owned).collect()
    }

    /// Whether an owner wants the focused program to get the keys, too.
    fn passes_through(&self, id: &BindingId) -> bool {
        let BindingId::Owned { owner, id } = id else {
            return false;
        };
        let owners = lock(&self.0.owners);
        let owner = owners.get(owner);
        owner.is_some_and(|owner| owner.pass_through.contains(id))
    }

    /// Makes the system know exactly the bindings that are wanted.
    fn apply(&self, keys: &dyn GlobalKeys) {
        let can_have_more = can_have_more(keys.more_modifiers());
        let Plan {
            specs,
            mut rejected,
            elsewhere,
        } = plan(self.wanted(), can_have_more);
        *lock(&self.0.elsewhere) = elsewhere;
        let ids: BTreeMap<String, BindingId> = specs
            .iter()
            .map(|(id, spec)| (spec.id.clone(), id.clone()))
            .collect();
        let specs = specs.into_iter().map(|(id, spec)| {
            let pass_through = self.passes_through(&id);
            spec.with_pass_through(pass_through)
        });
        let specs: Vec<_> = specs.collect();
        self.note_bound(&specs);
        let refused = keys.replace_all(specs);
        for (spec, error) in refused {
            if let Some(id) = ids.get(&spec.id) {
                rejected.insert(id.clone(), BindingHealth::Refused(error.to_string()));
            }
        }
        *lock(&self.0.rejected) = rejected;
        self.review(&keys.status());
    }

    /// Reports what does not work.
    fn review(&self, status: &HotkeyStatus) {
        *lock(&self.0.capture_problem) = status.capture_problem.clone();
        let mut problems: Vec<Diagnostic> = status
            .bindings
            .iter()
            .filter(|binding| binding.state == BindingState::Failed)
            .map(|binding| {
                let failure = BindingFailure::of(binding, status);
                Diagnostic::warning(
                    ServiceId::Shortcuts,
                    format!("binding:{}", binding.id),
                    format!(
                        "{} for \"{}\" does not work. {}",
                        binding.shortcut.display_for(Platform::current()),
                        binding.description,
                        failure.reason
                    ),
                )
                .with_fix(failure.fix)
            })
            .collect();
        let wanted = self.wanted();
        *lock(&self.0.in_force) = in_force(&wanted, status);
        *lock(&self.0.answered) = answered(&wanted, status, &lock(&self.0.rejected));
        *lock(&self.0.combinations) = self.combinations(&wanted, status);
        let titles: BTreeMap<BindingId, String> = (wanted.into_iter())
            .map(|wanted| (wanted.id, wanted.title))
            .collect();
        problems.extend(lock(&self.0.rejected).iter().map(|(id, health)| {
            let title = titles.get(id).cloned().unwrap_or_else(|| id.to_string());
            Diagnostic::warning(
                ServiceId::Shortcuts,
                format!("binding:{id}"),
                format!(
                    "the shortcut of \"{title}\" is not in use: {}",
                    super::sentence(&health.text())
                ),
            )
            .with_fix("Choose other keys.")
        }));
        (self.0.diagnostics).replace(ServiceId::Shortcuts, "binding:", problems);
        self.0.changes.publish(());
    }

    /// How the bindings do with more modifiers held.
    fn combinations(
        &self,
        wanted: &[Wanted],
        status: &HotkeyStatus,
    ) -> BTreeMap<BindingId, Combinations> {
        let how = self.more_modifiers();
        let can_have_more = can_have_more(how);
        let elsewhere = lock(&self.0.elsewhere);
        let of = |wanted: &Wanted| {
            let binding = (status.binding(&wanted.id.to_string()))
                .filter(|it| it.state == BindingState::Active && it.shortcut == wanted.shortcut);
            let is_on = wanted.more && can_have_more;
            let backend = binding.and_then(|it| it.backend);
            Combinations {
                is_on,
                elsewhere: (elsewhere.get(&wanted.id).cloned())
                    .filter(|_| is_on)
                    .unwrap_or_default(),
                missing: binding.map(|it| it.missing.clone()).unwrap_or_default(),
                backend,
                is_one_entry: how == MoreModifiers::Quiet && backend == Some(BackendKind::Portal),
            }
        };
        (wanted.iter())
            .map(|wanted| (wanted.id.clone(), of(wanted)))
            .collect()
    }

    fn dispatch(&self, event: &HotkeyEvent) {
        let pressed = event.state == HotkeyState::Pressed;
        self.note_held(&event.id, pressed);
        if pressed {
            *lock(&self.0.last) = Some((event.id.clone(), Instant::now()));
        }
        let Some((owner, id)) = event.id.split_once(':') else {
            return;
        };
        if owner == "command" {
            if pressed {
                let request = Request::Invoke(Invocation::new(id));
                if self.0.requests.send(request).is_err() {
                    log::debug!("a shortcut was pressed while quitting");
                }
            }
            return;
        }
        if let Some(owner) = lock(&self.0.owners).get(owner) {
            // Fails when the owner is on its way out.
            let _ = owner.events.send(ShortcutEvent {
                id: id.to_owned(),
                pressed,
                at: event.at,
            });
        }
    }

    fn note_held(&self, id: &str, pressed: bool) {
        // Without a modifier there is nothing in it that would change another shortcut. What the user holds
        // besides it is not a part of it, and letting go of the key says nothing about that.
        let has_modifiers = (lock(&self.0.bound).get(id))
            .is_some_and(|(shortcut, _)| shortcut.modifiers != Modifiers::NONE);
        let mut held = lock(&self.0.held);
        if pressed && has_modifiers {
            held.insert(id.to_owned());
        } else if !pressed {
            held.remove(id);
            self.0.let_go.notify_all();
        }
    }

    /// Takes over the bindings that the system is about to know. One that is gone or has other keys
    /// now may never be reported as released.
    fn note_bound(&self, specs: &[HotkeySpec]) {
        let new: BTreeMap<_, _> = (specs.iter())
            .map(|spec| (spec.id.clone(), (spec.shortcut, spec.also.clone())))
            .collect();
        let old = std::mem::replace(&mut *lock(&self.0.bound), new.clone());
        lock(&self.0.held).retain(|id| new.contains_key(id) && new.get(id) == old.get(id));
        self.0.let_go.notify_all();
    }

    /// Waits until the user has let go of the keys of every binding, also of those that started a
    /// macro, but not longer than `timeout`: a modifier that is still down would change a simulated
    /// shortcut. Whether they have.
    pub(super) fn wait_until_released(&self, timeout: Duration) -> bool {
        let waited = self
            .0
            .let_go
            .wait_timeout_while(lock(&self.0.held), timeout, |held| !held.is_empty());
        // A thread that panicked with the lock left a whole set behind.
        let (held, _) = waited.unwrap_or_else(std::sync::PoisonError::into_inner);
        held.is_empty()
    }

    fn wake(&self) {
        // When it is full, the thread is about to look anyway.
        let _ = self.0.wake.try_send(());
    }

    /// The shortcut a command has now, to show it.
    pub fn of(&self, command: &CommandId) -> Option<Shortcut> {
        let command = self.0.commands.get(command.as_str())?;
        Bindings::load(&self.0.settings).of(&command)
    }

    /// Every command with its shortcut, and whether the user chose that. In the order of the ids.
    ///
    /// Without those that [need arguments](Command::needs_args): keys have none to give. One that
    /// was given a shortcut all the same is there, so that it can be taken away. So is a
    /// [former](Command::is_former) one.
    pub fn commands(&self) -> Vec<(Command, Option<Shortcut>, bool)> {
        let bindings = Bindings::load(&self.0.settings);
        let mut commands = self.0.commands.list_with_former();
        commands.sort_by(|a, b| a.id.cmp(&b.id));
        commands
            .into_iter()
            .map(|command| {
                let shortcut = bindings.of(&command);
                let chosen = bindings.is_chosen(&command);
                (command, shortcut, chosen)
            })
            .filter(|(command, shortcut, _)| {
                !(command.needs_args || command.is_former) || shortcut.is_some()
            })
            .collect()
    }

    /// Every binding and how it is doing. May look at the system, so call it off the main thread,
    /// or once per [`Self::subscribe`] message, not for every frame.
    pub fn list(&self) -> Vec<BindingInfo> {
        let status = self.0.slot.get().map(|keys| keys.status()).ok();
        let rejected = lock(&self.0.rejected).clone();
        let combinations = lock(&self.0.combinations).clone();
        self.wanted()
            .into_iter()
            .map(|wanted| {
                let Wanted {
                    id,
                    title,
                    shortcut,
                    ..
                } = wanted;
                let known = || {
                    let binding = status.as_ref()?.binding(&id.to_string())?;
                    Some(BindingHealth::System(binding.clone()))
                };
                let health = rejected
                    .get(&id)
                    .cloned()
                    .or_else(known)
                    .unwrap_or(BindingHealth::Unknown);
                BindingInfo {
                    combinations: combinations.get(&id).cloned().unwrap_or_default(),
                    id,
                    title,
                    shortcut,
                    health,
                }
            })
            .collect()
    }

    /// How a shortcut gets to work with more modifiers held on this system. Cheap.
    pub fn more_modifiers(&self) -> MoreModifiers {
        let keys = self.0.slot.get();
        keys.map_or_else(
            |_| deck_hotkeys::more_modifiers(),
            |keys| keys.more_modifiers(),
        )
    }

    /// Whether a shortcut that the user has just recorded is to work with more modifiers held. Not where
    /// that costs the user something.
    pub fn starts_with_more_modifiers(&self, shortcut: Option<Shortcut>) -> bool {
        self.more_modifiers() == MoreModifiers::Quiet
            && shortcut.is_some_and(Shortcut::suggests_more_modifiers)
    }

    /// How a binding does with more modifiers held. Cheap: it does not ask the system.
    pub fn combinations_of(&self, id: &BindingId) -> Combinations {
        let combinations = lock(&self.0.combinations);
        combinations.get(id).cloned().unwrap_or_default()
    }

    /// The line for the configuration of Hyprland that runs a binding whatever modifiers are held. The key
    /// is named by its code, since most layouts have another name for F13.
    pub fn hyprland_bind(&self, id: &BindingId, shortcut: Shortcut) -> Option<String> {
        let names = [
            (Modifiers::META, "SUPER"),
            (Modifiers::CTRL, "CTRL"),
            (Modifiers::ALT, "ALT"),
            (Modifiers::SHIFT, "SHIFT"),
        ];
        let held = names
            .iter()
            .filter(|(one, _)| shortcut.modifiers.contains(*one));
        let mut keys: Vec<String> = held.map(|(_, name)| (*name).to_owned()).collect();
        // Counted as X11 does.
        keys.push(format!("code:{}", shortcut.key()?.to_evdev() + 8));
        let (keys, app) = (keys.join(" + "), super::system::DESKTOP_ID);
        // A shortcut from before a change of names still has the former one there.
        let id = id.to_string();
        let known = self.0.slot.get().ok().and_then(|it| it.desktop_id(&id));
        let id = known.unwrap_or(id);
        Some(format!(
            "hl.bind(\"{keys}\", hl.dsp.global(\"{app}:{id}\"), {{ ignore_mods = true }})"
        ))
    }

    /// Whether the shortcut of a command also works with more modifiers held, as far as it is up to the
    /// settings.
    pub fn has_more_modifiers(&self, command: &CommandId) -> bool {
        Bindings::load(&self.0.settings).has_more_modifiers(command.as_str())
    }

    /// Lets the shortcut of a command also work with more modifiers held, or no longer.
    pub fn set_more_modifiers(&self, command: &CommandId, on: bool) -> Result<(), SettingsError> {
        keybindings::store_more_modifiers(&self.0.settings, command.as_str(), on)
    }

    /// Whether pressing these keys carries out a binding right now. Cheap: it does not ask the
    /// system.
    pub fn is_in_force(&self, shortcut: Shortcut) -> bool {
        (lock(&self.0.in_force).values()).any(|keys| keys.contains(&shortcut))
    }

    /// The bindings that these keys carry out right now.
    pub fn in_force_on(&self, shortcut: Shortcut) -> Vec<BindingId> {
        let in_force = lock(&self.0.in_force);
        let found = in_force.iter().filter(|(_, keys)| keys.contains(&shortcut));
        found.map(|(id, _)| id.clone()).collect()
    }

    /// The bindings that these keys belong to when the deck presses them, with the keys that the system
    /// really has for each, which can be several. What the system does not tell is left out. See
    /// [`HotkeyManager::uses_of`]. Cheap: it does not ask the system.
    pub fn uses_of(&self, shortcut: Shortcut) -> Vec<KeyUse> {
        let uses = (self.0.slot.get()).map_or_else(|_| Vec::new(), |keys| keys.uses_of(shortcut));
        if uses.is_empty() {
            return Vec::new();
        }
        let wanted = self.wanted();
        let named = uses.into_iter().filter_map(|found| {
            let binding = (wanted.iter()).find(|wanted| wanted.id.to_string() == found.id)?;
            Some(KeyUse {
                id: binding.id.clone(),
                title: binding.title.clone(),
                effect: found.effect,
                is_exact: found.is_exact,
            })
        });
        named.collect()
    }

    /// Whether the system has still to say if it takes these keys for this binding. Cheap.
    pub fn is_unanswered(&self, id: &BindingId, shortcut: Shortcut) -> bool {
        lock(&self.0.answered).get(id) != Some(&shortcut)
    }

    /// What becomes of a key that the deck presses while it belongs to a shortcut of ours: it never
    /// runs it, but not every desktop hands it on to the app in front. This is for a shortcut that is
    /// not registered yet; see [`Self::uses_of`] for the others. `None` while the system knows no
    /// shortcuts of ours. Cheap.
    pub fn own_keys(&self) -> Option<KeyEffect> {
        self.0.own.effect(None)
    }

    /// Whether the deck is pressing keys, or was a moment ago: the keys that a window gets then may not
    /// be the user's. Cheap.
    pub fn are_keys_ours(&self) -> bool {
        self.0.own.is_busy(OWN_KEYS)
    }

    /// The keys that carry out this binding right now, which are not those that were asked for
    /// where the desktop gave it others. Those that were asked for come first. None while pressing them
    /// does nothing. Cheap, like [`Self::is_in_force`].
    pub fn keys_in_force(&self, id: &BindingId) -> Vec<Shortcut> {
        lock(&self.0.in_force).get(id).cloned().unwrap_or_default()
    }

    /// The keys that run the shortcut that was pressed last, if that was not longer than `within` ago. The
    /// system does not tell which of them were pressed. None if it does not tell which it has.
    pub(super) fn just_pressed(&self, within: Duration) -> Vec<Shortcut> {
        let last = lock(&self.0.last).clone();
        let Some((last, _)) = last.filter(|(_, at)| at.elapsed() < within) else {
            return Vec::new();
        };
        let in_force = lock(&self.0.in_force);
        let mut found = in_force.iter().filter(|(id, _)| id.to_string() == last);
        found
            .next()
            .map(|(_, keys)| keys.clone())
            .unwrap_or_default()
    }

    /// All keys that may run something of ours, with those of more modifiers: those that the system was
    /// asked for, and those it has.
    pub(super) fn all_keys(&self) -> Vec<Shortcut> {
        let mut all: Vec<_> = (lock(&self.0.bound).values())
            .flat_map(|(own, also)| std::iter::once(own).chain(also).copied())
            .collect();
        all.extend(lock(&self.0.in_force).values().flatten());
        all
    }

    /// The system's own view, with the backends and why some are not available. May take a moment.
    pub fn system_status(&self) -> Result<HotkeyStatus, ServiceError> {
        Ok(self.0.slot.get()?.status())
    }

    /// A message whenever [`Self::list`] may have changed.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }

    /// Who has these keys as its own, not counting `except`. One that only has them as a further
    /// combination gives way.
    pub fn taken_by(&self, shortcut: Shortcut, except: Option<&BindingId>) -> Option<BindingInfo> {
        let mut wanted = self.wanted().into_iter();
        let is_it =
            |it: &Wanted| it.shortcut.distinct() == shortcut.distinct() && Some(&it.id) != except;
        wanted.find(is_it).map(Wanted::into_info)
    }

    /// Gives a command these keys, or none at all with `None`. Takes effect at once and is saved.
    /// After an error every binding is as it was.
    pub fn bind(
        &self,
        command: &CommandId,
        shortcut: Option<Shortcut>,
        on_conflict: OnConflict,
    ) -> Result<(), BindError> {
        let entry = self
            .0
            .commands
            .get(command.as_str())
            .ok_or_else(|| BindError::UnknownCommand(command.clone()))?;
        let Some(shortcut) = shortcut else {
            let choice = vec![(entry, Some(Binding::Unbound))];
            keybindings::store(&self.0.settings, choice, false)?;
            return Ok(());
        };
        shortcut.is_valid_global()?;
        let mut choices = self.make_room(command, shortcut, on_conflict)?;
        // Other keys have a default of their own.
        let with_more = match self.of(command) == Some(shortcut) {
            true => self.has_more_modifiers(command),
            false => self.starts_with_more_modifiers(Some(shortcut)),
        };
        choices.push((entry, Some(Binding::Keys(shortcut))));
        keybindings::store(&self.0.settings, choices, with_more)?;
        Ok(())
    }

    /// Gives a command its default shortcut back.
    pub fn reset(&self, command: &CommandId, on_conflict: OnConflict) -> Result<(), BindError> {
        let entry = self
            .0
            .commands
            .get(command.as_str())
            .ok_or_else(|| BindError::UnknownCommand(command.clone()))?;
        let mut choices = match default_of(&entry) {
            Some(shortcut) => self.make_room(command, shortcut, on_conflict)?,
            None => Vec::new(),
        };
        choices.push((entry, None));
        keybindings::store(&self.0.settings, choices, false)?;
        Ok(())
    }

    /// Gives every command its default shortcut back, in one step. A command whose default an owner
    /// has by now is left without one; these are returned, each with who has its keys.
    pub fn reset_all(&self) -> Result<Vec<(Command, BindingInfo)>, BindError> {
        let owned: Vec<_> = (self.wanted().into_iter())
            .filter(|wanted| matches!(wanted.id, BindingId::Owned { .. }))
            .collect();
        let mut choices = Vec::new();
        let mut left = Vec::new();
        for (command, _, is_chosen) in self.commands() {
            if !is_chosen {
                continue;
            }
            let default = default_of(&command);
            let default = default.map(Shortcut::distinct);
            let holder = (owned.iter()).find(|it| Some(it.shortcut.distinct()) == default);
            if let Some(holder) = holder.cloned() {
                left.push((command.clone(), holder.into_info()));
                choices.push((command, Some(Binding::Unbound)));
            } else {
                choices.push((command, None));
            }
        }
        keybindings::store(&self.0.settings, choices, false)?;
        Ok(left)
    }

    /// The commands that have to give up these keys for `command`, or who does not. Changes
    /// nothing, so that a refusal leaves every binding as it was.
    fn make_room(
        &self,
        command: &CommandId,
        shortcut: Shortcut,
        on_conflict: OnConflict,
    ) -> Result<Vec<(Command, Option<Binding>)>, BindError> {
        let mut losers = Vec::new();
        for wanted in self.wanted() {
            if wanted.shortcut.distinct() != shortcut.distinct() {
                continue;
            }
            let Wanted { id, title, .. } = wanted;
            match &id {
                BindingId::Command(id) if id == command => {}
                BindingId::Command(id) if on_conflict == OnConflict::Replace => {
                    // One that is gone by now needs no room.
                    let loser = self.0.commands.get(id.as_str());
                    losers.extend(loser.map(|loser| (loser, Some(Binding::Unbound))));
                }
                _ => {
                    return Err(BindError::Taken {
                        shortcut,
                        by: id,
                        title,
                    });
                }
            }
        }
        Ok(losers)
    }

    /// Takes the place of an owner of shortcuts that are not commands, such as "macros". An
    /// earlier owner with the same name loses its shortcuts.
    ///
    /// The desktop keeps the keys that a user chose there only for bindings that exist when the
    /// application starts, so take ownership and register in [`crate::pages::Page::install`].
    pub fn owner(&self, name: &str) -> ShortcutOwner {
        debug_assert!(!name.contains(':') && name != "command", "{name}");
        let (events, receiver) = flume::unbounded();
        let owner = Owner {
            shortcuts: Vec::new(),
            pass_through: BTreeSet::new(),
            events: events.clone(),
        };
        lock(&self.0.owners).insert(name.to_owned(), owner);
        self.wake();
        ShortcutOwner {
            name: name.to_owned(),
            events: receiver,
            identity: events,
            service: self.clone(),
        }
    }

    /// Whether the app in front never gets the keys of a shortcut, whatever
    /// [`ShortcutOwner::set_pass_through`] says: only the desktop has them here. May look at the
    /// system, like [`Self::system_status`].
    pub fn always_keeps_keys(&self) -> bool {
        self.system_status().is_ok_and(|status| {
            let mut backends = status.backends.iter().peekable();
            backends.peek().is_some() && backends.all(|it| it.backend == BackendKind::Portal)
        })
    }

    /// Whether shortcuts can be recorded anywhere, not only in our own window. Cheap.
    pub fn can_capture(&self) -> bool {
        self.0.slot.get().is_ok() && lock(&self.0.capture_problem).is_none()
    }

    /// Waits until the user presses the keys of a new shortcut. Blocks for up to `timeout`, so use
    /// [`Self::start_capture`] on the main thread.
    ///
    /// Esc cancels, and no other program gets the keys meanwhile. `on_held` hears of the modifiers
    /// that are held so far.
    pub fn capture(
        &self,
        timeout: Duration,
        mut on_held: impl FnMut(Modifiers),
    ) -> Result<Shortcut, CaptureError> {
        let keys = self.0.slot.get()?;
        let mut options = CaptureOptions::new(timeout);
        options.exclusive = true;
        Ok(keys.capture(options, &mut on_held)?)
    }

    /// [`Self::capture`] on a thread of its own. Dropping the result cancels it.
    ///
    /// An error means that nothing was started: record the keys in the window instead.
    pub fn start_capture(&self, timeout: Duration) -> Result<Capture, CaptureError> {
        let keys = self.0.slot.get()?;
        if let Some(problem) = lock(&self.0.capture_problem).clone() {
            return Err(ServiceError::unavailable(ServiceId::Shortcuts, problem).into());
        }
        let (updates, receiver) = flume::unbounded();
        let this = self.clone();
        std::thread::Builder::new()
            .name("shortcut capture".into())
            .spawn(move || {
                let held = updates.clone();
                let result = this.capture(timeout, move |modifiers| {
                    let _ = held.send(CaptureUpdate::Held(modifiers));
                });
                // Fails when nobody waits for it any more.
                let _ = updates.send(CaptureUpdate::Done(result));
            })
            .map_err(|error| ServiceError::unavailable(ServiceId::Shortcuts, error))?;
        Ok(Capture {
            updates: receiver,
            keys,
        })
    }

    /// Every key and mouse button from now on, for recording macros. Drop the receiver to stop.
    /// [`super::macros::raw_input`] makes an event of the macro recorder from one of these.
    pub fn raw_events(&self) -> Result<Receiver<RawEvent>, CaptureError> {
        Ok(self.0.slot.get()?.raw_events()?)
    }

    /// Opens the page of the desktop's settings with our shortcuts, where there is one.
    pub fn open_desktop_settings(&self) -> Result<(), CaptureError> {
        Ok(self.0.slot.get()?.open_desktop_settings()?)
    }
}

/// The shortcut a command has until the user chooses one.
fn default_of(command: &Command) -> Option<Shortcut> {
    if command.id.as_str() == TOGGLE_PALETTE {
        PaletteSettings::default().toggle_shortcut
    } else {
        command.default_shortcut
    }
}

struct Sources {
    events: Receiver<HotkeyEvent>,
    statuses: Receiver<BindingStatus>,
    settings: Receiver<deck_core::settings::SettingsChange>,
    registry: Receiver<deck_core::command::RegistryChange>,
}

/// The bindings that work, with the keys that carry them out. One that is about to work counts, so
/// that nothing flickers while it is set up. One that waits for an answer of the user, that failed
/// or that was refused does not: its keys do nothing.
fn in_force(wanted: &[Wanted], status: &HotkeyStatus) -> BTreeMap<BindingId, Vec<Shortcut>> {
    let keys_of = |wanted: &Wanted| {
        let binding = status.binding(&wanted.id.to_string())?;
        // The system has not heard of a change yet.
        if binding.shortcut != wanted.shortcut {
            return None;
        }
        let asked = std::iter::once(&binding.shortcut).chain(&binding.also);
        let mut keys: Vec<Shortcut> = match binding.state {
            BindingState::Active if !binding.keys.is_empty() => binding.keys.clone(),
            BindingState::Active | BindingState::Starting => asked.copied().collect(),
            BindingState::WaitingForUser | BindingState::Disabled | BindingState::Failed => {
                return None;
            }
        };
        // Whatever the desktop's wording was read as, typing and moving must go on.
        keys.retain(|keys| keys.is_valid_global().is_ok());
        keys.sort_by_key(|keys| *keys != wanted.shortcut);
        (!keys.is_empty()).then_some(keys)
    };
    let wanted = wanted.iter();
    wanted
        .filter_map(|wanted| Some((wanted.id.clone(), keys_of(wanted)?)))
        .collect()
}

/// The bindings about which the system has said yes or no, or that were not even passed on to it.
fn answered(
    wanted: &[Wanted],
    status: &HotkeyStatus,
    rejected: &BTreeMap<BindingId, BindingHealth>,
) -> BTreeMap<BindingId, Shortcut> {
    let is_answered = |id: &BindingId, shortcut: Shortcut| {
        rejected.contains_key(id)
            || (status.binding(&id.to_string())).is_some_and(|binding| {
                binding.shortcut == shortcut && binding.state != BindingState::Starting
            })
    };
    (wanted.iter())
        .filter(|wanted| is_answered(&wanted.id, wanted.shortcut))
        .map(|wanted| (wanted.id.clone(), wanted.shortcut))
        .collect()
}

impl Wanted {
    fn into_info(self) -> BindingInfo {
        BindingInfo {
            id: self.id,
            title: self.title,
            shortcut: self.shortcut,
            health: BindingHealth::Unknown,
            combinations: Combinations::default(),
        }
    }
}

/// Whether bindings can ask for more modifiers here.
const fn can_have_more(how: MoreModifiers) -> bool {
    matches!(how, MoreModifiers::Quiet | MoreModifiers::Listed)
}

/// What the system is to know.
struct Plan {
    specs: Vec<(BindingId, HotkeySpec)>,
    /// The bindings that are not passed on, and why.
    rejected: BTreeMap<BindingId, BindingHealth>,
    /// The combinations that a binding would have if they were not another's, with what that one does.
    elsewhere: BTreeMap<BindingId, Vec<(Shortcut, String)>>,
}

/// Gives each shortcut to the first binding that wants it, and then the further combinations as
/// [`share_out`] says.
fn plan(wanted: Vec<Wanted>, can_have_more: bool) -> Plan {
    // By the keys as far as the system tells them apart.
    let mut taken: BTreeMap<Shortcut, String> = BTreeMap::new();
    let mut rejected = BTreeMap::new();
    let mut specs = Vec::new();
    let mut own = Vec::new();
    for wanted in wanted {
        let Wanted {
            id,
            title,
            shortcut,
            more,
        } = wanted;
        if let Err(error) = shortcut.is_valid_global() {
            rejected.insert(id, BindingHealth::Refused(error.to_string()));
        } else if let Some(with) = taken.get(&shortcut.distinct()) {
            rejected.insert(id, BindingHealth::Conflict { with: with.clone() });
        } else {
            taken.insert(shortcut.distinct(), title.clone());
            let spec = HotkeySpec::new(id.to_string(), shortcut, title);
            specs.push((id, spec));
            own.push((shortcut, more && can_have_more));
        }
    }
    let shares = share_out(&own);
    for (share, (_, spec)) in shares.iter().zip(&specs) {
        let share = share
            .iter()
            .map(|keys| (keys.distinct(), spec.description.clone()));
        taken.extend(share);
    }
    let mut elsewhere = BTreeMap::new();
    for ((share, (id, spec)), (shortcut, more)) in shares.into_iter().zip(&mut specs).zip(own) {
        if more {
            let all = shortcut.with_more_modifiers().into_iter();
            let lost = all.filter(|keys| !share.contains(keys));
            let lost = lost.filter_map(|keys| Some((keys, taken.get(&keys.distinct())?.clone())));
            elsewhere.insert(id.clone(), lost.collect());
        }
        spec.also = share;
    }
    Plan {
        specs,
        rejected,
        elsewhere,
    }
}

/// A feature's shortcuts that are not commands. Dropping it gives them back.
pub struct ShortcutOwner {
    name: String,
    events: Receiver<ShortcutEvent>,
    /// Tells this owner from a later one with the same name.
    identity: Sender<ShortcutEvent>,
    service: Shortcuts,
}

impl ShortcutOwner {
    /// Presses and releases. Clones of the receiver share the messages.
    pub fn events(&self) -> &Receiver<ShortcutEvent> {
        &self.events
    }

    fn change(&self, change: impl FnOnce(&mut Vec<OwnedShortcut>)) {
        self.change_owner(|owner| change(&mut owner.shortcuts));
    }

    fn change_owner(&self, change: impl FnOnce(&mut Owner)) {
        if let Some(owner) = lock(&self.service.0.owners).get_mut(&self.name)
            && owner.events.same_channel(&self.identity)
        {
            change(owner);
        }
        self.service.wake();
    }

    /// Says for which of its shortcuts the focused program should get the keys, too. That is up to
    /// the system: [`BindingStatus::consumed`] tells whether it worked out.
    pub fn set_pass_through(&self, ids: BTreeSet<String>) {
        self.change_owner(|owner| owner.pass_through = ids);
    }

    /// Adds a shortcut, or changes the one with this id. An error means that the keys can never be
    /// a global shortcut. Whether they work shows in [`Shortcuts::list`] a moment later.
    pub fn register(
        &self,
        id: impl Into<String>,
        shortcut: Shortcut,
        description: impl Into<String>,
    ) -> Result<(), InvalidGlobalShortcut> {
        shortcut.is_valid_global()?;
        let new = OwnedShortcut {
            id: id.into(),
            shortcut,
            more_modifiers: false,
            description: description.into(),
        };
        self.change(|shortcuts| {
            match shortcuts.iter_mut().find(|old| old.id == new.id) {
                Some(old) => *old = new,
                None => shortcuts.push(new),
            };
        });
        Ok(())
    }

    /// Removes a shortcut.
    pub fn unregister(&self, id: &str) {
        self.change(|shortcuts| shortcuts.retain(|shortcut| shortcut.id != id));
    }

    /// Makes these the only shortcuts of this owner. Unchanged ones are not interrupted.
    pub fn replace_all(&self, new: Vec<OwnedShortcut>) {
        self.change(|shortcuts| *shortcuts = new);
    }
}

impl Drop for ShortcutOwner {
    fn drop(&mut self) {
        {
            let mut owners = lock(&self.service.0.owners);
            let is_ours = owners
                .get(&self.name)
                .is_some_and(|owner| owner.events.same_channel(&self.identity));
            if is_ours {
                owners.remove(&self.name);
            }
        }
        self.service.wake();
    }
}

/// News from a running [`Capture`].
#[derive(Debug, Clone, PartialEq)]
pub enum CaptureUpdate {
    /// These modifiers are held.
    Held(Modifiers),
    /// The end: the keys, or why there are none. Ask [`Shortcut::is_valid_global`] about them.
    Done(Result<Shortcut, CaptureError>),
}

/// A recording of a shortcut that runs. Dropping it cancels it.
pub struct Capture {
    updates: Receiver<CaptureUpdate>,
    keys: Arc<dyn GlobalKeys>,
}

impl Capture {
    /// What happens, up to [`CaptureUpdate::Done`]. Bridge it with [`crate::bridge::deliver`].
    pub fn updates(&self) -> &Receiver<CaptureUpdate> {
        &self.updates
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // The sender is gone once the recording has ended, and then another one may be running.
        if !self.updates.is_disconnected() {
            self.keys.cancel_capture();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_hotkeys::{BackendAttempt, BackendStatus};

    fn keys(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    fn wanted(id: &BindingId, title: &str, shortcut: &str, more: bool) -> Wanted {
        Wanted {
            id: id.clone(),
            title: title.into(),
            shortcut: keys(shortcut),
            more,
        }
    }

    #[test]
    fn combinations_are_shared_out_and_say_who_has_them() {
        let id = |id: &str| BindingId::Command(id.into());
        let list = || {
            vec![
                wanted(&id("a"), "Voice", "F13", true),
                wanted(&id("b"), "Mute", "Ctrl+F13", false),
                // Refused, so it takes nothing from the first one.
                wanted(&id("c"), "Clash", "Ctrl+F13", true),
            ]
        };
        let shared = plan(list(), true);
        assert_eq!(shared.specs.len(), 2);
        assert_eq!(shared.specs[0].1.also.len(), 14);
        assert!(shared.specs[1].1.also.is_empty());
        let mute = [(keys("Ctrl+F13"), "Mute".to_owned())];
        assert_eq!(shared.elsewhere[&id("a")], mute);
        // Where the system cannot do it, nothing is asked for.
        let without = plan(list(), false);
        assert!(without.specs.iter().all(|(_, spec)| spec.also.is_empty()));
        assert!(without.elsewhere.is_empty());
    }

    /// "MicMute" can be in the settings of an earlier version. A window records that key as F20.
    #[test]
    fn a_twin_of_a_key_is_the_same_key() {
        let id = |id: &str| BindingId::Command(id.into());
        let twins = vec![
            wanted(&id("a"), "Mute", "MicMute", false),
            wanted(&id("b"), "Talk", "F20", true),
            wanted(&id("c"), "Deafen", "Ctrl+MicMute", false),
        ];
        let plan = plan(twins, true);
        let is_linux = Platform::current() == Platform::Linux;
        assert_eq!(plan.specs.len(), if is_linux { 2 } else { 3 });
        assert_eq!(plan.rejected.contains_key(&id("b")), is_linux);

        let shortcuts = Shortcuts::new(
            &SettingsStore::in_memory(),
            &CommandRegistry::new(),
            flume::unbounded().0,
            &Diagnostics::default(),
            &Bus::new(),
            &OwnInput::default(),
        );
        let owner = shortcuts.owner("macros");
        owner.register("mute", keys("MicMute"), "Mute").unwrap();
        let taken = shortcuts.taken_by(keys("F20"), None);
        assert_eq!(taken.map(|it| it.title), is_linux.then(|| "Mute".into()));
        assert_eq!(shortcuts.taken_by(keys("Ctrl+F20"), None), None);
    }

    #[test]
    fn combinations_that_do_not_work_are_named() {
        let show = |text: &str| keys(text).display_for(Platform::current());
        let because = |list: &[(&str, &str)]| Combinations {
            missing: (list.iter())
                .map(|(text, why)| (keys(text), (*why).to_owned()))
                .collect(),
            ..Combinations::default()
        };
        let taken = "another program has it";
        let one = because(&[("Ctrl+F13", taken)]).problem();
        let [ctrl, shift] = ["Ctrl+F13", "Shift+F13"].map(show);
        let expected = format!("Works, but not as {ctrl}: another program has it.");
        assert_eq!(one, Some(expected));
        let two = because(&[("Ctrl+F13", taken), ("Shift+F13", taken)]).problem();
        let expected = format!("Works, but not as {ctrl} and {shift}: another program has them.");
        assert_eq!(two, Some(expected));
        let gone = "removed in the desktop's settings";
        let many = [("Ctrl+F13", taken), ("Shift+F13", gone)];
        let expected = format!(
            "Works, but not as {ctrl}: another program has it. Nor as {shift}: removed in the \
             desktop's settings."
        );
        assert_eq!(because(&many).problem(), Some(expected));
        let mixed = [("Ctrl+F13", taken), ("Alt+F13", gone), ("Shift+F13", taken)];
        let mixed = because(&mixed).problem().unwrap();
        assert_eq!(mixed.matches("another program").count(), 1, "{mixed}");
        assert_eq!(Combinations::default().problem(), None);
        let others = Combinations {
            elsewhere: vec![(keys("Ctrl+F13"), "Mute".into())],
            ..Combinations::default()
        };
        let expected = format!("{ctrl} runs \u{201c}Mute\u{201d} instead.");
        assert_eq!(others.others(), Some(expected));
    }

    #[test]
    fn the_reader_is_told_all_keys_of_a_binding() {
        let shortcuts = Shortcuts::new(
            &SettingsStore::in_memory(),
            &CommandRegistry::new(),
            flume::unbounded().0,
            &Diagnostics::default(),
            &Bus::new(),
            &OwnInput::default(),
        );
        let id = BindingId::Command("a.b".into());
        let more = vec![keys("Shift+F13"), keys("Ctrl+F13")];
        shortcuts.note_bound(&[
            HotkeySpec::new(id.to_string(), keys("F13"), "").with_also(more.clone())
        ]);
        let all = [vec![keys("F13")], more].concat();
        assert_eq!(shortcuts.all_keys(), all);
        *lock(&shortcuts.0.last) = Some((id.to_string(), Instant::now()));
        assert_eq!(shortcuts.just_pressed(Duration::from_secs(9)), []);
        lock(&shortcuts.0.in_force).insert(id, all.clone());
        assert_eq!(shortcuts.just_pressed(Duration::from_secs(9)), all);
        assert_eq!(shortcuts.just_pressed(Duration::ZERO), []);
    }

    #[test]
    fn a_failure_names_the_remedy_for_its_cause() {
        let backend = |backend, available, message: &str| BackendStatus {
            backend,
            available,
            message: message.into(),
        };
        let failed = |backend, message: &str| BackendAttempt {
            backend,
            state: BindingState::Failed,
            message: message.into(),
        };
        let binding = |shortcut: &str, attempts: Vec<BackendAttempt>| BindingStatus {
            id: "a:b".into(),
            description: "B".into(),
            shortcut: keys(shortcut),
            also: Vec::new(),
            effective_text: None,
            keys: Vec::new(),
            missing: Vec::new(),
            state: BindingState::Failed,
            backend: None,
            consumed: false,
            reason: "All of it".into(),
            attempts,
        };
        let mut status = HotkeyStatus {
            bindings: Vec::new(),
            backends: vec![backend(BackendKind::Portal, true, "Works.")],
            capture_problem: None,
        };
        let refusal = "It gave no keys. You can still set them.";
        let refused = binding("Ctrl+Alt+X", vec![failed(BackendKind::Portal, refusal)]);
        let found = BindingFailure::of(&refused, &status);
        assert!(found.desktop_settings);
        assert_eq!(found.reason, "It gave no keys.");
        assert_eq!(found.fix, "You can still set them. Or choose other keys.");

        // Without a portal its settings have nothing to offer, and other keys do not help.
        status.backends[0].available = false;
        let missing = "There is no portal. KDE Plasma has one.";
        let none = binding("Ctrl+Alt+X", vec![failed(BackendKind::Portal, missing)]);
        let found = BindingFailure::of(&none, &status);
        assert_eq!(found.reason, "There is no portal.");
        assert_eq!(found.fix, "KDE Plasma has one.");
        assert!(!found.desktop_settings);

        let taken = binding("Ctrl+Alt+X", vec![failed(BackendKind::X11, "Taken.")]);
        let found = BindingFailure::of(&taken, &status);
        assert_eq!(found.reason, "All of it.");
        assert_eq!(found.fix, "Choose other keys.");
    }

    #[test]
    fn a_binding_is_in_force_with_the_keys_that_work() {
        let id = BindingId::Owned {
            owner: "macros".into(),
            id: "one".into(),
        };
        let other = BindingId::Command("a.b".into());
        let found = |asked: &str, state, effective: Option<&str>| {
            let status = HotkeyStatus {
                bindings: vec![BindingStatus {
                    id: id.to_string(),
                    description: "One".into(),
                    shortcut: keys("F2"),
                    also: vec![keys("Ctrl+F2")],
                    effective_text: None,
                    keys: effective.map(keys).into_iter().collect(),
                    missing: Vec::new(),
                    state,
                    backend: None,
                    consumed: true,
                    reason: String::new(),
                    attempts: Vec::new(),
                }],
                backends: Vec::new(),
                capture_problem: None,
            };
            let wanted = [
                wanted(&id, "One", asked, true),
                // It lost its keys to the other one, so the system does not know it.
                wanted(&other, "Command", asked, false),
            ];
            let found = in_force(&wanted, &status);
            assert!(!found.contains_key(&other));
            let found = found.get(&id).cloned().unwrap_or_default();
            found.iter().map(Shortcut::to_string).collect::<Vec<_>>()
        };
        let none = [""; 0];
        use BindingState::*;
        assert_eq!(found("F2", Active, Some("F2")), ["F2"]);
        assert_eq!(found("F2", Active, None), ["F2", "Ctrl+F2"], "not told");
        assert_eq!(found("F2", Active, Some("F9")), ["F9"]);
        assert_eq!(found("F2", Active, Some("A")), none);
        assert_eq!(found("F2", Starting, None), ["F2", "Ctrl+F2"]);
        for state in [WaitingForUser, Disabled, Failed] {
            assert_eq!(found("F2", state, Some("F2")), none, "{state:?}");
        }
        assert_eq!(found("F3", Active, Some("F2")), none, "old news");
    }

    #[test]
    fn nothing_is_in_force_once_the_service_failed() {
        let shortcuts = Shortcuts::new(
            &SettingsStore::in_memory(),
            &CommandRegistry::new(),
            flume::unbounded().0,
            &Diagnostics::default(),
            &Bus::new(),
            &OwnInput::default(),
        );
        let id = BindingId::Command("a.b".into());
        lock(&shortcuts.0.in_force).insert(id.clone(), vec![keys("F2")]);
        assert!(shortcuts.is_in_force(keys("F2")));
        assert_eq!(shortcuts.in_force_on(keys("F2")), [id]);
        let changes = shortcuts.subscribe();
        shortcuts.give_up(ServiceError::unavailable(ServiceId::Shortcuts, "no thread"));
        assert!(!shortcuts.is_in_force(keys("F2")));
        assert!(changes.try_recv().is_ok(), "the windows hear of it");
    }

    #[test]
    fn the_first_binding_gets_the_keys() {
        let command = BindingId::Command("a.b".into());
        let owned = |id: &str| BindingId::Owned {
            owner: "macros".into(),
            id: id.into(),
        };
        let list = vec![
            wanted(&command, "Command", "Ctrl+F5", false),
            wanted(&owned("one"), "One", "Ctrl+F5", false),
            wanted(&owned("two"), "Two", "Ctrl+F6", false),
            wanted(&owned("three"), "Three", "A", false),
        ];
        let Plan {
            specs, rejected, ..
        } = plan(list, true);
        let ids: Vec<_> = specs.iter().map(|(_, spec)| spec.id.as_str()).collect();
        assert_eq!(ids, ["command:a.b", "macros:two"]);
        assert_eq!(
            rejected[&owned("one")],
            BindingHealth::Conflict {
                with: "Command".into()
            }
        );
        assert!(matches!(
            rejected[&owned("three")],
            BindingHealth::Refused(_)
        ));
    }
}
