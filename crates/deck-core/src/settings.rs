//! The settings store.
//!
//! All settings live in one `settings.toml` with a table per [`Section`]. A crate defines a section
//! as a plain serde struct, [registers](SettingsStore::register) it, and then reads and writes the
//! whole struct. A settings UI instead goes through [`SettingDescriptor`]s and addresses single
//! values as "section.key".
//!
//! ```
//! use deck_core::settings::*;
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Clone, Serialize, Deserialize)]
//! #[serde(default)]
//! struct Search {
//!     max_results: u32,
//! }
//!
//! impl Default for Search {
//!     fn default() -> Self {
//!         Self { max_results: 20 }
//!     }
//! }
//!
//! impl Section for Search {
//!     const NAME: &'static str = "search";
//!
//!     fn descriptors() -> Vec<SettingDescriptor> {
//!         vec![SettingDescriptor::new(
//!             Self::NAME,
//!             "max_results",
//!             "Results",
//!             SettingKind::number(5.0, 50.0, 1.0),
//!         )]
//!     }
//! }
//!
//! let store = SettingsStore::in_memory();
//! store.register::<Search>();
//! store.update::<Search>(|search| search.max_results = 30)?;
//! assert_eq!(store.get_value("search.max_results"), Some(30.into()));
//! # Ok::<(), SettingsError>(())
//! ```
//!
//! # Rules for sections
//!
//! - Keys of the struct are the keys of the table; put `#[serde(default)]` on it, so that a file
//!   from an older version still loads.
//! - TOML has no null: a `None` is written as a missing key and reads back as the default. So let
//!   an `Option` default to `None`, or for shortcuts use [`crate::shortcut::optional`].
//! - Secrets are stored as plain text, in a file only its owner can read (on Unix).
//! - Tables and keys the program does not know are kept, so that a newer version's settings survive
//!   an older one. Comments in the file are not.

use crate::accent::Accent;
use crate::bus::Bus;
use crate::fs::{self, FsError};
use crate::paths::Paths;
use crate::shortcut::Shortcut;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use toml::{Table, Value};

/// A table of the settings file as a type.
pub trait Section: Serialize + DeserializeOwned + Default + Clone {
    /// The name of the table: lowercase, no dots.
    const NAME: &'static str;

    /// The settings to show in the UI, in order. Settings left out still work.
    fn descriptors() -> Vec<SettingDescriptor>;
}

/// What a settings UI needs to know about one setting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingDescriptor {
    /// "section.key", for [`SettingsStore::get_value`] and [`SettingsStore::set_value`].
    pub id: String,
    /// [`Section::NAME`].
    pub section: String,
    /// The key in the section's table.
    pub key: String,
    /// A short name, such as "Theme".
    pub title: String,
    /// A sentence on what it does; may be empty.
    pub description: String,
    /// Extra words to find it by.
    pub keywords: Vec<String>,
    /// The control to show and the values it allows.
    pub kind: SettingKind,
}

impl SettingDescriptor {
    /// A descriptor without description and keywords.
    pub fn new(section: &str, key: &str, title: impl Into<String>, kind: SettingKind) -> Self {
        Self {
            id: format!("{section}.{key}"),
            section: section.to_owned(),
            key: key.to_owned(),
            title: title.into(),
            description: String::new(),
            keywords: Vec::new(),
            kind,
        }
    }

    /// Sets the description.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Sets the keywords.
    #[must_use]
    pub fn with_keywords<S: Into<String>>(mut self, keywords: impl IntoIterator<Item = S>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }
}

/// The control for a setting. The comment on each says which TOML value it takes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    /// A switch: a boolean.
    Toggle,
    /// A line of text: a string.
    Text,
    /// A line of text shown as dots, such as an API key: a string.
    Secret,
    /// A slider or stepper: an integer or float, whichever the field is.
    Number {
        /// The smallest value.
        min: f64,
        /// The largest value.
        max: f64,
        /// The distance between values.
        step: f64,
        /// What follows the number, such as "ms"; may be empty.
        unit: String,
    },
    /// One of a few values: a string.
    Choice {
        /// The value and the label of each option.
        options: Vec<(String, String)>,
    },
    /// A shortcut recorder: a string for [`Shortcut`], or "" for none (the field needs
    /// [`crate::shortcut::optional`]).
    Shortcut,
    /// A color picker: a string for [`Accent`], so `#rrggbb` or a preset's name. A field of type
    /// [`Rgb`](crate::color::Rgb) only takes the former.
    Color,
    /// A file picker: a string.
    Path {
        /// Pick a directory instead of a file.
        directory: bool,
    },
    /// An editable list: an array.
    List,
}

impl SettingKind {
    /// A [`Number`](Self::Number) without a unit.
    pub fn number(min: f64, max: f64, step: f64) -> Self {
        Self::number_in(min, max, step, "")
    }

    /// A [`Number`](Self::Number) with a unit.
    pub fn number_in(min: f64, max: f64, step: f64, unit: impl Into<String>) -> Self {
        Self::Number {
            min,
            max,
            step,
            unit: unit.into(),
        }
    }

    /// A [`Choice`](Self::Choice) from (value, label) pairs.
    pub fn choice<V: Into<String>, L: Into<String>>(
        options: impl IntoIterator<Item = (V, L)>,
    ) -> Self {
        Self::Choice {
            options: options
                .into_iter()
                .map(|(value, label)| (value.into(), label.into()))
                .collect(),
        }
    }

    /// Says what is wrong with a value for this control.
    fn check(&self, value: &Value) -> Result<(), String> {
        let text = || {
            value
                .as_str()
                .ok_or_else(|| format!("expected a string, got {}", article(value)))
        };
        match self {
            Self::Toggle if value.is_bool() => Ok(()),
            Self::Toggle => Err(format!("expected true or false, got {}", article(value))),
            Self::Text | Self::Secret | Self::Path { .. } => text().map(drop),
            Self::Number { min, max, .. } => match number(value) {
                Some(n) if (*min..=*max).contains(&n) => Ok(()),
                Some(n) => Err(format!("{n} is not between {min} and {max}")),
                None => Err(format!("expected a number, got {}", article(value))),
            },
            Self::Choice { options } => {
                let text = text()?;
                if options.iter().any(|(value, _)| value == text) {
                    Ok(())
                } else {
                    let values: Vec<_> = options.iter().map(|(value, _)| value.as_str()).collect();
                    Err(format!("{text:?} is not one of {}", values.join(", ")))
                }
            }
            Self::Shortcut => match text()? {
                "" => Ok(()),
                text => (text.parse::<Shortcut>().map(drop)).map_err(|e| e.to_string()),
            },
            Self::Color => (text()?.parse::<Accent>().map(drop)).map_err(|e| e.to_string()),
            Self::List if value.is_array() => Ok(()),
            Self::List => Err(format!("expected a list, got {}", article(value))),
        }
    }
}

fn article(value: &Value) -> String {
    format!("a value of type {}", value.type_str())
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(n) => Some(*n),
        _ => None,
    }
}

/// A section has changed; [`get`](SettingsStore::get) it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChange {
    /// [`Section::NAME`] of the section.
    pub section: String,
}

/// Why settings could not be opened, changed or saved.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The settings file could not be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// No registered section describes this id.
    #[error("there is no setting {0:?}")]
    UnknownSetting(String),
    /// The value does not fit the setting.
    #[error("invalid value for {id}: {reason}")]
    InvalidValue {
        /// The setting.
        id: String,
        /// What is wrong.
        reason: String,
    },
    /// A section could not be turned into a table.
    #[error("cannot store the section {section}: {reason}")]
    Encode {
        /// The section.
        section: &'static str,
        /// What is wrong.
        reason: String,
    },
}

/// The settings. Clones share them; every method can be called from any thread.
#[derive(Clone)]
pub struct SettingsStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: Option<PathBuf>,
    state: RwLock<State>,
    /// Held while writing the file, so that saves happen in order.
    saving: Mutex<()>,
    changes: Bus<SettingsChange>,
}

#[derive(Default)]
struct State {
    /// The content of the file, including what nobody here knows.
    root: Table,
    sections: Vec<Registered>,
    /// Goes up with every change; the store is dirty while it is ahead of `saved`.
    revision: u64,
    saved: u64,
}

struct Registered {
    name: &'static str,
    descriptors: Vec<SettingDescriptor>,
    /// The section's table with defaults filled in.
    effective: fn(&Table) -> Table,
    /// Whether a table loads as the section.
    check: fn(Table) -> Result<(), String>,
}

impl SettingsStore {
    /// How many changes a subscriber can fall behind before it misses some.
    pub const CHANGE_CAPACITY: usize = 1024;

    /// Opens the settings file of `paths`, with [`General`] and [`Appearance`] registered.
    ///
    /// A missing file means defaults. A file that is not TOML is set aside under another name with
    /// a warning, so that nothing in it is lost, and the defaults apply. Only a file that cannot be
    /// read (or set aside) is an error.
    pub fn open(paths: &Paths) -> Result<Self, SettingsError> {
        let path = paths.settings_file();
        let root = match fs::load_toml(&path) {
            Ok(root) => root,
            Err(error) if error.is_not_found() => Table::new(),
            Err(error) => {
                let not_toml = match &error {
                    FsError::ParseToml { .. } => true,
                    FsError::Read { source, .. } => {
                        source.kind() == std::io::ErrorKind::InvalidData
                    }
                    _ => false,
                };
                if !not_toml {
                    return Err(error.into());
                }
                let seconds = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |time| time.as_secs());
                let aside = path.with_file_name(format!("settings.broken-{seconds}.toml"));
                std::fs::rename(&path, &aside).map_err(|source| FsError::Write {
                    path: aside.clone(),
                    source,
                })?;
                log::warn!(
                    "{error}; using defaults, the old file is now {}",
                    aside.display()
                );
                Table::new()
            }
        };
        Ok(Self::with(Some(path), root))
    }

    /// A store that is never written anywhere, for tests and as a fallback.
    pub fn in_memory() -> Self {
        Self::with(None, Table::new())
    }

    fn with(path: Option<PathBuf>, root: Table) -> Self {
        let store = Self {
            inner: Arc::new(Inner {
                path,
                state: RwLock::new(State {
                    root,
                    ..State::default()
                }),
                saving: Mutex::new(()),
                changes: Bus::with_capacity(Self::CHANGE_CAPACITY),
            }),
        };
        store.register::<General>();
        store.register::<Appearance>();
        store
    }

    /// Makes a section's descriptors known, after those already registered. Registering a section
    /// again replaces its descriptors.
    ///
    /// [`Self::get`] and [`Self::set`] work without it; the "section.key" methods do not.
    pub fn register<T: Section>(&self) {
        let mut descriptors = T::descriptors();
        descriptors.retain(|d| {
            let fits = d.section == T::NAME && d.id == format!("{}.{}", d.section, d.key);
            if !fits {
                log::error!("descriptor {} does not belong to {}", d.id, T::NAME);
            }
            fits
        });
        let registered = Registered {
            name: T::NAME,
            descriptors,
            effective: |root| encode(&load::<T>(root)).unwrap_or_default(),
            check: |table| decode::<T>(table).map(drop).map_err(|e| message(&e)),
        };
        let sections = &mut self.inner.state.write().sections;
        match sections.iter_mut().find(|s| s.name == T::NAME) {
            Some(existing) => *existing = registered,
            None => sections.push(registered),
        }
    }

    /// The descriptors of every registered section, in registration order.
    pub fn all_descriptors(&self) -> Vec<SettingDescriptor> {
        let state = self.inner.state.read();
        let all = state.sections.iter().flat_map(|s| &s.descriptors);
        all.cloned().collect()
    }

    /// Reads a section. When it is missing or does not load, the result is the default (and the
    /// latter is logged).
    pub fn get<T: Section>(&self) -> T {
        load(&self.inner.state.read().root)
    }

    /// Stores a section and tells subscribers, if that changes anything.
    pub fn set<T: Section>(&self, value: &T) -> Result<(), SettingsError> {
        let mut state = self.inner.state.write();
        let changed = store(&mut state, value)?;
        drop(state);
        self.announce(changed, T::NAME);
        Ok(())
    }

    /// Changes a section in place, without another thread getting in between.
    ///
    /// The store is locked while `change` runs, so `change` must not use it.
    pub fn update<T: Section>(&self, change: impl FnOnce(&mut T)) -> Result<(), SettingsError> {
        let mut state = self.inner.state.write();
        let mut value = load::<T>(&state.root);
        change(&mut value);
        let changed = store(&mut state, &value)?;
        drop(state);
        self.announce(changed, T::NAME);
        Ok(())
    }

    /// The value of a setting by descriptor id, defaults included. `None` if the id is unknown or
    /// the value is an unset `Option`.
    pub fn get_value(&self, id: &str) -> Option<Value> {
        let state = self.inner.state.read();
        let (section, descriptor) = state.describe(id)?;
        (section.effective)(&state.root).remove(&descriptor.key)
    }

    /// Changes a setting by descriptor id.
    ///
    /// The value must suit the descriptor's kind and the section's type. An integer is accepted for
    /// a float field, and a whole float for an integer field.
    pub fn set_value(&self, id: &str, value: impl Into<Value>) -> Result<(), SettingsError> {
        self.change_value(id, Some(value.into()))
    }

    /// Puts a setting back to its default.
    pub fn reset_value(&self, id: &str) -> Result<(), SettingsError> {
        self.change_value(id, None)
    }

    fn change_value(&self, id: &str, value: Option<Value>) -> Result<(), SettingsError> {
        let invalid = |reason| SettingsError::InvalidValue {
            id: id.to_owned(),
            reason,
        };
        let mut state = self.inner.state.write();
        let (section, descriptor) = state
            .describe(id)
            .ok_or_else(|| SettingsError::UnknownSetting(id.to_owned()))?;
        let name = section.name;
        let key = descriptor.key.clone();
        let effective = (section.effective)(&state.root);
        let value = match value {
            Some(value) => {
                descriptor.kind.check(&value).map_err(invalid)?;
                Some(like(value, effective.get(&key)))
            }
            None => None,
        };
        let apply = |mut table: Table| {
            match &value {
                Some(value) => table.insert(key.clone(), value.clone()),
                None => table.remove(&key),
            };
            table
        };
        let stored = state.root.get(name).and_then(Value::as_table);
        let stored = stored.cloned().unwrap_or_default();
        let loads = |table: &Table| (section.check)(table.clone());
        let mut table = apply(stored.clone());
        if loads(&table).is_err() {
            // Something else in the section may be broken. Everyone sees defaults then, so this
            // change makes those defaults explicit, keeping the unknown keys if they are not what
            // is broken.
            let mut repaired = stored;
            repaired.extend(effective.clone());
            table = apply(repaired);
            if loads(&table).is_err() {
                table = apply(effective);
                loads(&table).map_err(invalid)?;
            }
        }
        let changed = state.replace(name, table);
        drop(state);
        self.announce(changed, name);
        Ok(())
    }

    /// Receives the name of every section that changes from now on. A subscriber that is
    /// [`Self::CHANGE_CAPACITY`] changes behind misses some.
    pub fn subscribe(&self) -> flume::Receiver<SettingsChange> {
        self.inner.changes.subscribe()
    }

    fn announce(&self, changed: bool, section: &str) {
        if changed {
            self.inner.changes.publish(SettingsChange {
                section: section.to_owned(),
            });
        }
    }

    /// Whether there are changes that [`Self::save`] has not written. Call `save` a moment after
    /// the last change rather than on each one.
    pub fn is_dirty(&self) -> bool {
        let state = self.inner.state.read();
        state.revision != state.saved
    }

    /// Writes the file atomically. Does nothing without changes. After an error the store is still
    /// dirty.
    pub fn save(&self) -> Result<(), SettingsError> {
        let _saving = self.inner.saving.lock();
        let (root, revision) = {
            let state = self.inner.state.read();
            if state.revision == state.saved {
                return Ok(());
            }
            (state.root.clone(), state.revision)
        };
        if let Some(path) = &self.inner.path {
            fs::save_toml(path, &root)?;
        }
        // Changes made while writing keep the store dirty.
        self.inner.state.write().saved = revision;
        Ok(())
    }

    /// The settings file; `None` for [`Self::in_memory`].
    pub fn path(&self) -> Option<&std::path::Path> {
        self.inner.path.as_deref()
    }
}

impl fmt::Debug for SettingsStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // No values: some are secrets.
        f.debug_struct("SettingsStore")
            .field("path", &self.inner.path)
            .field("dirty", &self.is_dirty())
            .finish_non_exhaustive()
    }
}

impl State {
    fn describe(&self, id: &str) -> Option<(&Registered, &SettingDescriptor)> {
        self.sections.iter().find_map(|section| {
            let descriptor = section.descriptors.iter().find(|d| d.id == id)?;
            Some((section, descriptor))
        })
    }

    /// Replaces a section's table; returns whether it differs.
    fn replace(&mut self, name: &str, table: Table) -> bool {
        let table = Value::Table(table);
        if self.root.get(name) == Some(&table) {
            return false;
        }
        self.root.insert(name.to_owned(), table);
        self.revision += 1;
        true
    }
}

/// The error without the source snippet, which could quote a secret.
fn message(error: &toml::de::Error) -> String {
    error.message().to_owned()
}

/// Loads a section's table. Missing keys take the default even without `#[serde(default)]`.
fn decode<T: Section>(table: Table) -> Result<T, toml::de::Error> {
    table.clone().try_into().or_else(|error| {
        let Some(mut filled) = encode(&T::default()) else {
            return Err(error);
        };
        filled.extend(table);
        filled.try_into().map_err(|_| error)
    })
}

fn encode<T: Section>(value: &T) -> Option<Table> {
    Table::try_from(value).ok()
}

fn load<T: Section>(root: &Table) -> T {
    let reason = match root.get(T::NAME) {
        None => return T::default(),
        Some(Value::Table(table)) => match decode(table.clone()) {
            Ok(value) => return value,
            Err(error) => message(&error),
        },
        Some(other) => format!("expected a table, got {}", article(other)),
    };
    log::warn!("settings section {}: {reason}; using defaults", T::NAME);
    T::default()
}

/// Puts `value` into its section, keeping keys the type does not know.
fn store<T: Section>(state: &mut State, value: &T) -> Result<bool, SettingsError> {
    let new = Table::try_from(value).map_err(|error| SettingsError::Encode {
        section: T::NAME,
        reason: error.to_string(),
    })?;
    let stored = state.root.get(T::NAME).and_then(Value::as_table);
    let mut table = stored.cloned().unwrap_or_default();
    // What the type sees in the stored table: keys in here but not in `new` were removed by the
    // caller, while keys in neither are unknown and stay.
    let known = decode::<T>(table.clone()).ok().and_then(|old| encode(&old));
    merge(&mut table, &known.unwrap_or_default(), &new);
    if decode::<T>(table.clone()).is_err() {
        // A broken leftover, such as a value of the wrong type for an `Option` that is now `None`.
        table = new;
    }
    Ok(state.replace(T::NAME, table))
}

fn merge(stored: &mut Table, known: &Table, new: &Table) {
    stored.retain(|key, _| new.contains_key(key) || !known.contains_key(key));
    for (key, value) in new {
        match (stored.get_mut(key), value) {
            (Some(Value::Table(stored)), Value::Table(value)) => {
                let empty = Table::new();
                let known = known.get(key).and_then(Value::as_table).unwrap_or(&empty);
                merge(stored, known, value);
            }
            _ => {
                stored.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Turns a number into the kind of number `current` is, when nothing is lost.
fn like(value: Value, current: Option<&Value>) -> Value {
    match (&value, current) {
        (Value::Integer(n), Some(Value::Float(_))) => Value::Float(*n as f64),
        (Value::Float(n), Some(Value::Integer(_))) if n.fract() == 0.0 && n.abs() < 1e15 => {
            Value::Integer(*n as i64)
        }
        _ => value,
    }
}

/// How the application behaves as a whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// Start with the user's session.
    pub launch_at_login: bool,
    /// Start without showing the window.
    pub start_minimized: bool,
    /// Closing the window keeps the application running in the tray.
    pub close_to_tray: bool,
    /// Look for new versions.
    pub check_updates: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            start_minimized: false,
            close_to_tray: true,
            check_updates: true,
        }
    }
}

impl Section for General {
    const NAME: &'static str = "general";

    fn descriptors() -> Vec<SettingDescriptor> {
        let toggle =
            |key, title| SettingDescriptor::new(Self::NAME, key, title, SettingKind::Toggle);
        vec![
            toggle("launch_at_login", "Launch at login")
                .with_description("Start rizzy-deck when you sign in.")
                .with_keywords(["autostart", "startup", "boot"]),
            toggle("start_minimized", "Start minimized")
                .with_description("Start in the tray without opening the window.")
                .with_keywords(["hidden", "background"]),
            toggle("close_to_tray", "Close to tray")
                .with_description("Keep running in the tray when the window is closed.")
                .with_keywords(["quit", "exit", "background"]),
            toggle("check_updates", "Check for updates")
                .with_description("Look for new versions automatically.")
                .with_keywords(["upgrade", "version"]),
        ]
    }
}

/// Whether the interface is dark or light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    /// Always dark.
    Dark,
    /// Always light.
    Light,
}

/// How the application looks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Dark or light.
    pub theme: Theme,
    /// The accent color.
    pub accent: Accent,
    /// Blur what is behind the window.
    pub glass: bool,
    /// Opacity of the window background, limited to [`Appearance::OPACITY`] when loaded.
    #[serde(deserialize_with = "opacity")]
    pub window_opacity: f64,
    /// Size of everything relative to normal, limited to [`Appearance::SCALE`] when loaded.
    #[serde(deserialize_with = "scale")]
    pub ui_scale: f64,
    /// Replace movement with fades or nothing.
    pub reduce_motion: bool,
}

impl Appearance {
    /// The allowed window opacities, from a usable minimum.
    pub const OPACITY: std::ops::RangeInclusive<f64> = 0.5..=1.0;
    /// The allowed interface scales.
    pub const SCALE: std::ops::RangeInclusive<f64> = 0.75..=2.0;
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            accent: Accent::Green,
            glass: true,
            window_opacity: 0.85,
            ui_scale: 1.0,
            reduce_motion: false,
        }
    }
}

fn opacity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    limited(deserializer, Appearance::OPACITY)
}

fn scale<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    limited(deserializer, Appearance::SCALE)
}

/// A hand-edited opacity of 0 would leave the user without a window to fix it in.
fn limited<'de, D: Deserializer<'de>>(
    deserializer: D,
    range: std::ops::RangeInclusive<f64>,
) -> Result<f64, D::Error> {
    // NaN becomes the end of the range that is always usable.
    let value = f64::deserialize(deserializer)?;
    Ok(if value.is_nan() { 1.0 } else { value }.clamp(*range.start(), *range.end()))
}

impl Section for Appearance {
    const NAME: &'static str = "appearance";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let slider = |range: std::ops::RangeInclusive<f64>, step| {
            SettingKind::number(*range.start(), *range.end(), step)
        };
        vec![
            new(
                "theme",
                "Theme",
                SettingKind::choice([("system", "System"), ("dark", "Dark"), ("light", "Light")]),
            )
            .with_description("Follow the system or always use one theme.")
            .with_keywords(["dark mode", "light mode", "appearance"]),
            new("accent", "Accent color", SettingKind::Color)
                .with_description("The color of buttons, selections and highlights.")
                .with_keywords(["tint", "highlight", "colour"]),
            new("glass", "Translucent window", SettingKind::Toggle)
                .with_description("Blur what is behind the window.")
                .with_keywords(["glass", "blur", "transparency", "vibrancy"]),
            new(
                "window_opacity",
                "Window opacity",
                slider(Self::OPACITY, 0.01),
            )
            .with_description("How solid the translucent window is.")
            .with_keywords(["transparency", "alpha"]),
            new("ui_scale", "Interface scale", slider(Self::SCALE, 0.05))
                .with_description("The size of text and controls.")
                .with_keywords(["zoom", "font size", "dpi"]),
            new("reduce_motion", "Reduce motion", SettingKind::Toggle)
                .with_description("Turn off movement in animations.")
                .with_keywords(["animation", "accessibility"]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;
    use std::collections::BTreeMap;

    /// Deliberately without `#[serde(default)]`.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Demo {
        count: u32,
        ratio: f64,
        note: Option<String>,
        #[serde(with = "crate::shortcut::optional")]
        toggle: Option<Shortcut>,
        tags: Vec<String>,
        volumes: BTreeMap<String, i64>,
    }

    impl Default for Demo {
        fn default() -> Self {
            Self {
                count: 3,
                ratio: 0.5,
                note: None,
                toggle: "Ctrl+K".parse().ok(),
                tags: vec![],
                volumes: BTreeMap::new(),
            }
        }
    }

    impl Section for Demo {
        const NAME: &'static str = "demo";

        fn descriptors() -> Vec<SettingDescriptor> {
            let new = |key, kind| SettingDescriptor::new(Self::NAME, key, key, kind);
            vec![
                new("count", SettingKind::number_in(0.0, 10.0, 1.0, "x")),
                new("ratio", SettingKind::number(0.0, 1.0, 0.1)),
                new("note", SettingKind::Text),
                new("toggle", SettingKind::Shortcut),
                new("tags", SettingKind::List),
                SettingDescriptor::new("other", "stray", "Stray", SettingKind::Text),
            ]
        }
    }

    struct Files {
        _root: tempfile::TempDir,
        paths: Paths,
    }

    impl Files {
        fn new(content: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let paths = Paths::with_root(root.path());
            fs::write_atomic(paths.settings_file(), content).unwrap();
            Self { _root: root, paths }
        }

        fn open(&self) -> SettingsStore {
            let store = SettingsStore::open(&self.paths).unwrap();
            store.register::<Demo>();
            store
        }

        fn read(&self) -> Table {
            fs::load_toml(self.paths.settings_file()).unwrap()
        }
    }

    #[test]
    fn a_missing_file_means_defaults_and_nothing_is_written() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        let store = SettingsStore::open(&paths).unwrap();
        assert_eq!(store.get::<General>(), General::default());
        assert!(!store.is_dirty());
        store.save().unwrap();
        assert!(!paths.settings_file().exists());
    }

    #[test]
    fn changes_survive_a_restart() {
        let files = Files::new("");
        let store = files.open();
        let mut wanted = Appearance {
            theme: Theme::Light,
            accent: Accent::Custom(Rgb::new(1, 2, 3)),
            window_opacity: 0.9,
            ..Appearance::default()
        };
        store.set(&wanted).unwrap();
        store
            .update::<Appearance>(|a| a.reduce_motion = true)
            .unwrap();
        wanted.reduce_motion = true;
        assert!(store.is_dirty());
        store.save().unwrap();
        assert!(!store.is_dirty());
        assert_eq!(files.open().get::<Appearance>(), wanted);
        let table = files.read();
        assert_eq!(table["appearance"]["accent"].as_str(), Some("#010203"));
        assert_eq!(table["appearance"]["window_opacity"].as_float(), Some(0.9));
    }

    #[test]
    fn unknown_tables_and_keys_are_kept() {
        let files = Files::new(
            "version = 7\n[future]\nx = [1, 2]\n[general]\nnew_key = 'a'\nclose_to_tray = false\n",
        );
        let store = files.open();
        store
            .update::<General>(|g| g.launch_at_login = true)
            .unwrap();
        store.set_value("general.check_updates", false).unwrap();
        store.save().unwrap();
        let table = files.read();
        assert_eq!(table["version"].as_integer(), Some(7));
        assert_eq!(table["future"]["x"].as_array().unwrap().len(), 2);
        assert_eq!(table["general"]["new_key"].as_str(), Some("a"));
        assert_eq!(
            files.open().get::<General>(),
            General {
                launch_at_login: true,
                close_to_tray: false,
                check_updates: false,
                ..General::default()
            }
        );
    }

    #[test]
    fn removed_entries_do_not_come_back() {
        let store = SettingsStore::in_memory();
        store
            .update::<Demo>(|d| {
                d.note = Some("x".into());
                d.toggle = None;
                d.volumes = BTreeMap::from([("a".into(), 1), ("b".into(), 2)]);
            })
            .unwrap();
        store
            .update::<Demo>(|d| {
                d.note = None;
                d.volumes.remove("a");
            })
            .unwrap();
        let demo = store.get::<Demo>();
        assert_eq!((demo.note, demo.toggle), (None, None));
        assert_eq!(demo.volumes, BTreeMap::from([("b".into(), 2)]));
    }

    #[test]
    fn partial_sections_take_defaults_for_the_rest() {
        let files = Files::new("[demo]\ncount = 9\n");
        let expected = Demo {
            count: 9,
            ..Demo::default()
        };
        assert_eq!(files.open().get::<Demo>(), expected);
    }

    #[test]
    fn a_broken_section_reads_as_default_and_can_be_repaired() {
        let content =
            "[demo]\ncount = 'many'\nnote = 5\nextra = 1\n[general]\nclose_to_tray = false\n";
        let files = Files::new(content);
        let store = files.open();
        assert_eq!(store.get::<Demo>(), Demo::default());
        assert!(!store.get::<General>().close_to_tray, "others are fine");
        // One value at a time, through the UI.
        store.set_value("demo.ratio", 0.25).unwrap();
        let repaired = Demo {
            ratio: 0.25,
            ..Demo::default()
        };
        assert_eq!(store.get::<Demo>(), repaired);
        // As a whole.
        let demo = Demo {
            count: 1,
            ..Demo::default()
        };
        store.set(&demo).unwrap();
        assert_eq!(store.get::<Demo>(), demo);
        // A section that is not even a table.
        let store = Files::new("demo = 5").open();
        assert_eq!(store.get::<Demo>(), Demo::default());
        store.set_value("demo.count", 4).unwrap();
        assert_eq!(store.get::<Demo>().count, 4);
    }

    #[test]
    fn single_values_repair_a_section_with_another_broken_key() {
        let store = Files::new("[demo]\ncount = 'many'\nextra = 1\n").open();
        store.set_value("demo.ratio", 0.25).unwrap();
        let expected = Demo {
            ratio: 0.25,
            ..Demo::default()
        };
        assert_eq!(store.get::<Demo>(), expected);
        let extra = store.inner.state.read().root["demo"]["extra"].clone();
        assert_eq!(extra, Value::Integer(1));
    }

    #[test]
    fn a_file_that_is_not_toml_is_set_aside() {
        for content in [&b"general = {"[..], b"\xff\xfe\0"] {
            let files = Files::new("");
            std::fs::write(files.paths.settings_file(), content).unwrap();
            let store = files.open();
            assert_eq!(store.get::<General>(), General::default());
            let mut entries = std::fs::read_dir(&files.paths.config_dir).unwrap();
            let aside = entries.next().unwrap().unwrap().path();
            assert_eq!(std::fs::read(&aside).unwrap(), content);
            assert_ne!(aside, files.paths.settings_file());
        }
    }

    #[test]
    fn an_unreadable_file_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        std::fs::create_dir_all(paths.settings_file()).unwrap();
        let error = SettingsStore::open(&paths).unwrap_err();
        assert!(error.to_string().contains("settings.toml"), "{error}");
    }

    #[test]
    fn values_by_id_include_defaults() {
        let store = SettingsStore::in_memory();
        store.register::<Demo>();
        assert_eq!(store.get_value("demo.count"), Some(3.into()));
        assert_eq!(store.get_value("demo.toggle"), Some("Ctrl+K".into()));
        assert_eq!(store.get_value("demo.note"), None);
        assert_eq!(store.get_value("appearance.accent"), Some("green".into()));
        for unknown in ["demo.volumes", "demo", "", "nope.x", "other.stray"] {
            assert_eq!(store.get_value(unknown), None, "{unknown:?}");
            assert!(matches!(
                store.set_value(unknown, 1),
                Err(SettingsError::UnknownSetting(_))
            ));
        }
    }

    #[test]
    fn values_by_id_are_checked() {
        let store = SettingsStore::in_memory();
        store.register::<Demo>();
        let rejected: [(&str, Value); 13] = [
            ("demo.count", 11.into()),
            ("demo.count", 1.5.into()),
            ("demo.count", "3".into()),
            ("demo.ratio", f64::NAN.into()),
            ("demo.toggle", "Ctrl+".into()),
            ("demo.tags", "a".into()),
            ("demo.tags", vec![1, 2].into()),
            ("demo.note", 1.into()),
            ("general.close_to_tray", 1.into()),
            ("appearance.theme", "blue".into()),
            ("appearance.theme", true.into()),
            ("appearance.accent", "mauve".into()),
            ("appearance.window_opacity", 0.2.into()),
        ];
        for (id, value) in rejected {
            let error = store.set_value(id, value.clone()).unwrap_err();
            assert!(
                matches!(error, SettingsError::InvalidValue { .. }),
                "{id} = {value}"
            );
            assert!(error.to_string().contains(id));
        }
        assert!(!store.is_dirty());

        store.set_value("demo.count", 7.0).unwrap();
        store.set_value("demo.ratio", 1).unwrap();
        store.set_value("demo.note", "hi").unwrap();
        store.set_value("demo.toggle", "").unwrap();
        store.set_value("demo.tags", vec!["a", "b"]).unwrap();
        store.set_value("appearance.accent", "#f0a").unwrap();
        let demo = store.get::<Demo>();
        assert_eq!((demo.count, demo.ratio), (7, 1.0));
        assert_eq!((demo.note.as_deref(), demo.toggle), (Some("hi"), None));
        assert_eq!(demo.tags, ["a", "b"]);
        let accent = store.get::<Appearance>().accent;
        assert_eq!(accent, Accent::Custom(Rgb::new(255, 0, 170)));

        store.reset_value("demo.toggle").unwrap();
        store.reset_value("demo.count").unwrap();
        let demo = store.get::<Demo>();
        assert_eq!((demo.count, demo.toggle), (3, Demo::default().toggle));
    }

    #[test]
    fn subscribers_hear_about_real_changes_only() {
        let store = SettingsStore::in_memory();
        let changes = store.subscribe();
        store.set(&General::default()).unwrap();
        store.set(&General::default()).unwrap();
        store.clone().set_value("appearance.glass", false).unwrap();
        store.set_value("appearance.glass", false).unwrap();
        store.update::<Appearance>(|_| ()).unwrap();
        let sections: Vec<_> = changes.drain().map(|c| c.section).collect();
        // The first write makes the defaults explicit; so does the empty update.
        assert_eq!(sections, ["general", "appearance", "appearance"]);
    }

    #[test]
    fn dangerous_hand_edits_are_limited() {
        let store =
            Files::new("[appearance]\nwindow_opacity = 0.0\nui_scale = nan\nglass = false").open();
        let appearance = store.get::<Appearance>();
        assert_eq!(appearance.window_opacity, 0.5);
        assert_eq!(appearance.ui_scale, 1.0);
        assert!(!appearance.glass);
    }

    #[test]
    fn descriptors_come_in_registration_order_without_duplicates() {
        let store = SettingsStore::in_memory();
        store.register::<Demo>();
        store.register::<General>();
        let ids: Vec<_> = store.all_descriptors().into_iter().map(|d| d.id).collect();
        assert_eq!(ids[0], "general.launch_at_login");
        assert_eq!(ids.last().unwrap(), "demo.tags");
        assert_eq!(ids.iter().filter(|id| *id == &ids[0]).count(), 1);
        assert!(!ids.contains(&"other.stray".to_owned()));
        // Every built-in setting shows its default.
        for id in ids.iter().filter(|id| !id.starts_with("demo")) {
            let value = store.get_value(id).unwrap();
            store.set_value(id, value).unwrap();
        }
        assert_eq!(store.get::<Appearance>(), Appearance::default());
    }

    #[test]
    fn a_failed_save_stays_dirty() {
        let files = Files::new("");
        let store = files.open();
        store.set_value("general.close_to_tray", false).unwrap();
        let file = files.paths.settings_file();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(store.save().is_err());
        assert!(store.is_dirty());
        std::fs::remove_dir(&file).unwrap();
        store.save().unwrap();
        assert!(!store.is_dirty() && file.is_file());
    }

    #[test]
    fn concurrent_updates_are_not_lost() {
        let store = SettingsStore::in_memory();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        store.update::<Demo>(|d| d.count += 1).unwrap();
                    }
                });
            }
        });
        assert_eq!(store.get::<Demo>().count, 203);
    }

    #[test]
    fn debug_output_has_no_values() {
        let store = SettingsStore::in_memory();
        store.register::<Demo>();
        store.set_value("demo.note", "hunter2").unwrap();
        assert!(!format!("{store:?}").contains("hunter2"));
    }
}
