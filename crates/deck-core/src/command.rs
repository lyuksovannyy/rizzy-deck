//! The command registry: the one way features are triggered.
//!
//! A feature crate or the app registers a [`Command`] with a handler; hotkeys, macros and the
//! palette [invoke](CommandRegistry::invoke) it by id without knowing the feature.

use crate::bus::Bus;
use crate::platform::PlatformError;
use crate::renamed;
use crate::shortcut::Shortcut;
use flume::Receiver;
use parking_lot::RwLock;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt;
use std::sync::Arc;

/// The name of a command: dotted segments from general to specific, such as "recorder.toggle".
///
/// Cheap to clone. Use lowercase letters, digits, "-" and "_" in segments;
/// [`CommandId::is_well_formed`] checks this, and the registry logs a warning otherwise.
///
/// Stored ids of commands that were [renamed](crate::renamed) are read as the new ones.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(into = "String")]
pub struct CommandId(Arc<str>);

impl<'de> Deserialize<'de> for CommandId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        Ok(Self::new(renamed::current(&id)))
    }
}

impl CommandId {
    /// An id from its text, which is not checked.
    pub fn new(id: impl AsRef<str>) -> Self {
        Self(id.as_ref().into())
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the id is non-empty segments of `a-z 0-9 - _` joined by dots.
    pub fn is_well_formed(&self) -> bool {
        self.0.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
        })
    }

    /// Whether the id is `prefix` or lies below it. "macro.run" is below "macro" but not below
    /// "macro.r". A trailing dot in `prefix` is ignored.
    pub fn is_under(&self, prefix: &str) -> bool {
        self.0
            .strip_prefix(prefix.trim_end_matches('.'))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

impl AsRef<str> for CommandId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Lets maps keyed by id be searched with a `&str`.
impl std::borrow::Borrow<str> for CommandId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for CommandId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

impl From<String> for CommandId {
    fn from(id: String) -> Self {
        Self::new(id)
    }
}

impl From<CommandId> for String {
    fn from(id: CommandId) -> Self {
        id.0.as_ref().to_owned()
    }
}

/// The categories of the built-in commands: the page they belong to, or the application itself. They
/// are what the palette and the Shortcuts page group by. An extension's commands have its name.
pub mod category {
    /// The windows and pages, and the application as a whole.
    pub const APP: &str = crate::APP_NAME;
    /// How the application looks.
    pub const APPEARANCE: &str = "Appearance";
    /// Channels, mixes and the microphone.
    pub const MIXER: &str = "Mixer";
    /// The voices of the voice changer.
    pub const VOICE: &str = "Voice Changer";
    /// The routes, which send a sound past the mixer.
    pub const ROUTER: &str = "App Router";
    /// Scenes, recording, replay and the virtual camera.
    pub const RECORDER: &str = "Recorder";
    /// Sounds and boards.
    pub const SOUNDBOARD: &str = "Soundboard";
    /// Recognizing songs.
    pub const SONGS: &str = "Songs";
    /// The user's macros.
    pub const MACROS: &str = "Macros";
    /// Conversations and questions.
    pub const AI: &str = "AI";
    /// Installing and reloading extensions.
    pub const EXTENSIONS: &str = "Extensions";
    /// The menus around the pointer.
    pub const RADIAL: &str = "Radial Menus";
}

/// What a command is called and how it is presented.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// The stable id that shortcuts and macros refer to.
    pub id: CommandId,
    /// What it does, such as "Toggle recording".
    pub title: String,
    /// A second line or detail; may be empty.
    #[serde(default)]
    pub subtitle: String,
    /// The group it is listed under, such as "Recorder"; may be empty.
    #[serde(default)]
    pub category: String,
    /// Extra words to find it by.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The global shortcut it has until the user changes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_shortcut: Option<Shortcut>,
    /// Whether it does nothing without [arguments](Invocation::args), such as which sound to play.
    /// Such a command is for macros, extensions and the command line: the palette and the list of
    /// shortcuts, which have none to give, leave it out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_args: bool,
    /// Whether it is there only for the shortcuts, macros and extensions that have it from before, as
    /// something else does the same now. [`CommandRegistry::list`] leaves it out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_former: bool,
}

impl Command {
    /// A command with only an id and a title.
    pub fn new(id: impl Into<CommandId>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            category: String::new(),
            keywords: Vec::new(),
            icon: None,
            default_shortcut: None,
            needs_args: false,
            is_former: false,
        }
    }

    /// Sets the subtitle.
    #[must_use]
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// Sets the category.
    #[must_use]
    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        self.category = category.into();
        self
    }

    /// Sets the keywords.
    #[must_use]
    pub fn with_keywords<S: Into<String>>(mut self, keywords: impl IntoIterator<Item = S>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the icon name.
    #[must_use]
    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Marks it as one that needs arguments, see [`Self::needs_args`].
    #[must_use]
    pub fn with_needed_args(mut self) -> Self {
        self.needs_args = true;
        self
    }

    /// Marks it as one from before, see [`Self::is_former`].
    #[must_use]
    pub fn as_former(mut self) -> Self {
        self.is_former = true;
        self
    }

    /// Sets the default shortcut.
    #[must_use]
    pub fn with_shortcut(mut self, shortcut: Shortcut) -> Self {
        self.default_shortcut = Some(shortcut);
        self
    }
}

/// A request to run a command. Macros and shortcuts store it as it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invocation {
    /// Which command.
    pub command: CommandId,
    /// Its arguments, usually an object; null when there are none.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub args: serde_json::Value,
}

impl Invocation {
    /// An invocation without arguments.
    pub fn new(command: impl Into<CommandId>) -> Self {
        Self::with_args(command, serde_json::Value::Null)
    }

    /// An invocation with arguments, such as `serde_json::json!({ "scene": "Game" })`.
    pub fn with_args(command: impl Into<CommandId>, args: impl Into<serde_json::Value>) -> Self {
        Self {
            command: command.into(),
            args: args.into(),
        }
    }

    /// The arguments as a type, or [`CommandError::InvalidArgs`]. Use `Option<T>` when a command
    /// works without arguments.
    pub fn parse_args<T: DeserializeOwned>(&self) -> Result<T, CommandError> {
        T::deserialize(&self.args).map_err(|error| self.invalid_args(error.to_string()))
    }

    /// A [`CommandError::InvalidArgs`] for this invocation.
    pub fn invalid_args(&self, reason: impl Into<String>) -> CommandError {
        CommandError::InvalidArgs {
            command: self.command.clone(),
            reason: reason.into(),
        }
    }
}

impl From<CommandId> for Invocation {
    fn from(command: CommandId) -> Self {
        Self::new(command)
    }
}

/// Why a command did not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// Nothing is registered under this id.
    #[error("there is no command {0}")]
    NotFound(CommandId),
    /// The arguments do not fit the command.
    #[error("invalid arguments for {command}: {reason}")]
    InvalidArgs {
        /// Which command.
        command: CommandId,
        /// What is wrong with them.
        reason: String,
    },
    /// The command cannot run on this machine.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The command ran and failed. The message is shown to the user.
    #[error("{0}")]
    Failed(String),
}

impl CommandError {
    /// A [`Failed`](Self::Failed) error from any other error:
    /// `.map_err(CommandError::failed)`.
    pub fn failed(error: impl fmt::Display) -> Self {
        Self::Failed(error.to_string())
    }
}

/// The function behind a command.
///
/// It runs on the thread that invoked it, which may be the UI or the hotkey thread, so it must hand
/// long work to a thread of its own and return.
pub type CommandHandler = Arc<dyn Fn(&Invocation) -> Result<(), CommandError> + Send + Sync>;

/// A change to the set of commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryChange {
    /// A new command.
    Added(CommandId),
    /// A command was registered again, with a new description or handler.
    Updated(CommandId),
    /// A command is gone.
    Removed(CommandId),
}

/// The set of commands. Clones share it; every method can be called from any thread, including from
/// inside a handler and from the `Drop` of what a handler owns.
///
/// [`get`](Self::get) and [`invoke`](Self::invoke) also take the [former](crate::renamed) id of a
/// command. [`list`](Self::list) only has the new one.
#[derive(Clone)]
pub struct CommandRegistry {
    commands: Arc<RwLock<BTreeMap<CommandId, (Command, CommandHandler)>>>,
    changes: Bus<RegistryChange>,
}

impl CommandRegistry {
    /// How many changes a subscriber can fall behind before it misses some.
    pub const CHANGE_CAPACITY: usize = 4096;

    /// An empty registry.
    pub fn new() -> Self {
        Self {
            commands: Arc::default(),
            changes: Bus::with_capacity(Self::CHANGE_CAPACITY),
        }
    }

    /// Adds a command, or replaces the one with the same id and returns its description.
    pub fn register(&self, command: Command, handler: CommandHandler) -> Option<Command> {
        let id = command.id.clone();
        if !id.is_well_formed() {
            log::warn!("command id {id:?} should be dotted lowercase segments");
        }
        // Published under the lock, so that subscribers see changes in the order they happened.
        let mut commands = self.commands.write();
        match commands.entry(id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert((command, handler));
                self.changes.publish(RegistryChange::Added(id));
                None
            }
            Entry::Occupied(mut entry) => {
                let (old, old_handler) = entry.insert((command, handler));
                self.changes.publish(RegistryChange::Updated(id));
                // Dropping a handler runs code that may use the registry, so unlock first.
                drop(commands);
                drop(old_handler);
                Some(old)
            }
        }
    }

    /// Removes a command; returns whether it existed.
    pub fn unregister(&self, id: &str) -> bool {
        let mut commands = self.commands.write();
        let Some((id, removed)) = commands.remove_entry(id) else {
            return false;
        };
        self.changes.publish(RegistryChange::Removed(id));
        // See `register` for the order.
        drop(commands);
        drop(removed);
        true
    }

    /// Removes the command `prefix` and everything below it (see [`CommandId::is_under`]);
    /// returns how many there were.
    pub fn unregister_prefix(&self, prefix: &str) -> usize {
        let mut commands = self.commands.write();
        let removed: Vec<_> = commands
            .extract_if(.., |id, _| id.is_under(prefix))
            .collect();
        for (id, _) in &removed {
            self.changes.publish(RegistryChange::Removed(id.clone()));
        }
        // `removed` drops after this, see `register`.
        drop(commands);
        removed.len()
    }

    /// The command with this id.
    pub fn get(&self, id: &str) -> Option<Command> {
        let commands = self.commands.read();
        let found = commands
            .get(id)
            .or_else(|| commands.get(&*renamed::current(id)));
        found.map(|(command, _)| command.clone())
    }

    /// Every command, ordered by id, without the [former](Command::is_former) ones.
    pub fn list(&self) -> Vec<Command> {
        let mut all = self.list_with_former();
        all.retain(|command| !command.is_former);
        all
    }

    /// The same with the former ones, for whoever keeps what the user chose for a command.
    pub fn list_with_former(&self) -> Vec<Command> {
        let commands = self.commands.read();
        commands
            .values()
            .map(|(command, _)| command.clone())
            .collect()
    }

    /// Runs a command on the calling thread and returns its result.
    pub fn invoke(&self, invocation: &Invocation) -> Result<(), CommandError> {
        // The lock is released before the call, so a handler can use the registry.
        let handler = self
            .commands
            .read()
            .get(&invocation.command)
            .map(|(_, handler)| handler.clone());
        if let Some(handler) = handler {
            return handler(invocation);
        }
        match renamed::current(invocation.command.as_str()) {
            Cow::Owned(id) => self.invoke(&Invocation::with_args(id, invocation.args.clone())),
            Cow::Borrowed(_) => Err(CommandError::NotFound(invocation.command.clone())),
        }
    }

    /// Receives every later change. A subscriber that is [`Self::CHANGE_CAPACITY`] changes behind
    /// misses some, so treat a change as a hint to [`list`](Self::list) again.
    pub fn subscribe(&self) -> Receiver<RegistryChange> {
        self.changes.subscribe()
    }
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CommandRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.commands.read().keys()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn noop() -> CommandHandler {
        Arc::new(|_| Ok(()))
    }

    fn with(ids: &[&str]) -> CommandRegistry {
        let registry = CommandRegistry::new();
        for id in ids {
            registry.register(Command::new(*id, *id), noop());
        }
        registry
    }

    #[test]
    fn a_former_command_runs_and_is_not_offered() {
        let registry = with(&["mixer.new"]);
        registry.register(Command::new("mixer.old", "Old").as_former(), noop());
        assert_eq!(registry.list().len(), 1);
        assert_eq!(registry.list_with_former().len(), 2);
        assert!(registry.get("mixer.old").is_some());
        assert_eq!(registry.invoke(&Invocation::new("mixer.old")), Ok(()));
    }

    #[test]
    fn invoking_passes_the_arguments_and_the_result() {
        #[derive(Deserialize)]
        struct Args {
            scene: String,
        }
        let registry = CommandRegistry::new();
        registry.register(
            Command::new("recorder.scene", "Switch scene"),
            Arc::new(|invocation| {
                let args: Args = invocation.parse_args()?;
                Err(CommandError::failed(format!("no scene {}", args.scene)))
            }),
        );
        let run = |args| registry.invoke(&Invocation::with_args("recorder.scene", args));
        assert_eq!(
            run(json!({ "scene": "Game" })),
            Err(CommandError::Failed("no scene Game".into()))
        );
        assert!(matches!(
            run(json!({ "scene": 5 })),
            Err(CommandError::InvalidArgs { .. })
        ));
        assert!(matches!(
            run(serde_json::Value::Null),
            Err(CommandError::InvalidArgs { .. })
        ));
        assert_eq!(
            registry.invoke(&Invocation::new("nope")),
            Err(CommandError::NotFound("nope".into()))
        );
        let none: Option<u8> = Invocation::new("x").parse_args().unwrap();
        assert_eq!(none, None);
    }

    #[test]
    fn the_former_id_of_a_command_still_works() {
        let registry = CommandRegistry::new();
        registry.register(
            Command::new("soundboard.stop", "Stop"),
            Arc::new(|invocation| Err(CommandError::failed(&invocation.command))),
        );
        let old = Invocation::with_args("soundpad.stop", 1);
        assert_eq!(
            registry.invoke(&old),
            Err(CommandError::Failed("soundboard.stop".into()))
        );
        assert_eq!(registry.get("soundpad.stop").unwrap().title, "Stop");
        assert_eq!(registry.list().len(), 1, "the old id is not offered");
        assert_eq!(
            registry.invoke(&Invocation::new("soundpad.gone")),
            Err(CommandError::NotFound("soundboard.gone".into()))
        );

        // What macros and menus have stored is written with the new id the next time.
        let stored = json!({ "command": "soundpad.stop", "args": 1 });
        let read: Invocation = serde_json::from_value(stored).unwrap();
        assert_eq!(read, Invocation::with_args("soundboard.stop", 1));
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(written["command"], "soundboard.stop");
    }

    #[test]
    fn registering_again_replaces_and_reports_it() {
        let registry = CommandRegistry::new();
        let changes = registry.subscribe();
        let calls = Arc::new(AtomicUsize::new(0));
        assert_eq!(registry.register(Command::new("a.b", "Old"), noop()), None);
        let counter = calls.clone();
        let old = registry.register(
            Command::new("a.b", "New"),
            Arc::new(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
        );
        assert_eq!(old.unwrap().title, "Old");
        assert_eq!(registry.get("a.b").unwrap().title, "New");
        registry.invoke(&Invocation::new("a.b")).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(registry.unregister("a.b") && !registry.unregister("a.b"));
        assert_eq!(
            changes.drain().collect::<Vec<_>>(),
            [
                RegistryChange::Added("a.b".into()),
                RegistryChange::Updated("a.b".into()),
                RegistryChange::Removed("a.b".into()),
            ]
        );
    }

    #[test]
    fn prefixes_respect_segments() {
        let ids = [
            "soundboard",
            "soundboard.play.1",
            "soundboard.playlist",
            "sound",
        ];
        let registry = with(&ids);
        assert_eq!(registry.unregister_prefix("soundboard.play"), 1);
        assert_eq!(registry.unregister_prefix("soundboard."), 2);
        let left: Vec<_> = registry.list().into_iter().map(|c| c.id).collect();
        assert_eq!(left, ["sound".into()]);
    }

    #[test]
    fn the_list_is_ordered_by_id() {
        let ids: Vec<_> = with(&["b", "a.c", "a.b"])
            .list()
            .into_iter()
            .map(|c| c.id.to_string())
            .collect();
        assert_eq!(ids, ["a.b", "a.c", "b"]);
    }

    #[test]
    fn handlers_may_change_the_registry() {
        let registry = CommandRegistry::new();
        let inner = registry.clone();
        registry.register(
            Command::new("once", "Once"),
            Arc::new(move |_| {
                inner.register(Command::new("next", "Next"), noop());
                inner.unregister("once");
                inner.invoke(&Invocation::new("next"))
            }),
        );
        registry.invoke(&Invocation::new("once")).unwrap();
        assert!(registry.get("once").is_none() && registry.get("next").is_some());
    }

    #[test]
    fn dropping_a_handler_may_use_the_registry() {
        struct Feature(CommandRegistry);
        impl Drop for Feature {
            fn drop(&mut self) {
                self.0.unregister("feature.child");
            }
        }
        let removals: [fn(&CommandRegistry); 3] = [
            |r| assert!(r.unregister("feature.run")),
            |r| assert_eq!(r.unregister_prefix("feature.run"), 1),
            |r| {
                assert!(
                    r.register(Command::new("feature.run", "New"), noop())
                        .is_some()
                )
            },
        ];
        for remove in removals {
            let registry = with(&["feature.child"]);
            let feature = Feature(registry.clone());
            registry.register(
                Command::new("feature.run", "Run"),
                Arc::new(move |_| {
                    let _owned = &feature;
                    Ok(())
                }),
            );
            // On another thread, so that a deadlock fails the test instead of hanging it.
            let (done, finished) = flume::bounded(1);
            let shared = registry.clone();
            std::thread::spawn(move || {
                remove(&shared);
                let _ = done.send(());
            });
            let timeout = std::time::Duration::from_secs(10);
            finished.recv_timeout(timeout).expect("deadlock or panic");
            assert!(registry.get("feature.child").is_none());
        }
    }

    #[test]
    fn ids_are_checked_for_form() {
        for good in ["a", "recorder.toggle", "soundboard.play.3f-2_a"] {
            assert!(CommandId::new(good).is_well_formed(), "{good}");
        }
        for bad in ["", ".", "a.", ".a", "a..b", "A.b", "a b"] {
            assert!(!CommandId::new(bad).is_well_formed(), "{bad:?}");
        }
    }

    #[test]
    fn invocations_and_commands_are_stored_compactly() {
        let invocation = Invocation::new("a.b");
        let text = serde_json::to_string(&invocation).unwrap();
        assert_eq!(text, r#"{"command":"a.b"}"#);
        assert_eq!(
            serde_json::from_str::<Invocation>(&text).unwrap(),
            invocation
        );
        let command = Command::new("a.b", "T")
            .with_subtitle("s")
            .with_category("c")
            .with_keywords(["k"])
            .with_icon("i")
            .with_shortcut("Ctrl+K".parse().unwrap());
        let json = serde_json::to_value(&command).unwrap();
        assert_eq!(json["default_shortcut"], "Ctrl+K");
        assert_eq!(json.get("needs_args"), None);
        assert_eq!(serde_json::from_value::<Command>(json).unwrap(), command);
        let short: Command = serde_json::from_str(r#"{"id":"x","title":"X"}"#).unwrap();
        assert_eq!(short, Command::new("x", "X"));
        let needy = short.with_needed_args();
        let json = serde_json::to_value(&needy).unwrap();
        assert_eq!(json["needs_args"], true);
        assert_eq!(serde_json::from_value::<Command>(json).unwrap(), needy);
    }
}
