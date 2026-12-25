//! [`ExtensionHost`]: the extensions of the app, with no UI of its own.
//!
//! It is cheap to clone and usable from any thread. The app
//!
//! 1. makes one with [`ExtensionHost::new`] and [subscribes](ExtensionHost::events) to what
//!    extensions want shown,
//! 2. puts an [`ExtensionSurface`](crate::ExtensionSurface) in its window for each
//!    [`HostEvent::Show`],
//! 3. gives the palette's text to [`ExtensionHost::query_palette`] and a chosen row to
//!    [`ExtensionHost::activate`].
//!
//! Contributed commands are in the [`CommandRegistry`] while their extension is enabled, so
//! hotkeys and macros reach them like any other.
//!
//! # Instances
//!
//! The entry of an extension runs once per page or panel on the screen, and once more in the
//! background, without a view, when a command or a palette query needs it. Each finds out which it
//! is in `host.params.surface`. Commands and palette queries always go to the background instance.
//! Instances share settings and `nsh/storage`, and no memory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::Duration;

use deck_core::bus::Bus;
use deck_core::command::{CommandRegistry, Invocation};
use deck_core::fs::SetAside;
use deck_core::fuzzy::{FuzzyMatch, FuzzyMatcher};
use deck_core::paths::Paths;
use flume::Receiver;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::api::{PaletteRow, event};
use crate::capability::Capabilities;
use crate::code::{BuiltIn, OnPanic, Source, runs_scripts, watch_panics};
use crate::data::ExtensionData;
use crate::error::{ExtError, ManifestError};
use crate::extension::{Answers, Connection, Extension, Shared, Worker, lock};
use crate::manifest::{Manifest, RowAction};
use crate::store::{Status, Store};
use crate::theme::HostTheme;

/// Where an instance of an extension runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    /// A page in the main window.
    Page,
    /// An inline view in the palette.
    Panel,
    /// Nowhere on the screen.
    Background,
}

/// A page or panel of an extension, to be shown with
/// [`ExtensionSurface`](crate::ExtensionSurface).
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// The extension's id.
    pub extension: String,
    /// A page or a panel.
    pub kind: SurfaceKind,
    /// The page's or panel's id.
    pub id: String,
    /// What it is opened with: `host.params.surface.params`.
    pub params: Value,
}

impl Target {
    /// A page with no parameters.
    pub fn page(extension: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            extension: extension.into(),
            kind: SurfaceKind::Page,
            id: id.into(),
            params: Value::Null,
        }
    }

    /// A panel with no parameters.
    pub fn panel(extension: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            kind: SurfaceKind::Panel,
            ..Self::page(extension, id)
        }
    }
}

/// What the app is asked to do, or told. That the extensions themselves changed is told by
/// [`ExtensionHost::changes`].
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// Show a page or panel.
    Show(Target),
    /// Show a notification.
    Notify {
        /// Whose it is.
        extension: String,
        /// The first line.
        title: String,
        /// The rest; may be empty.
        body: String,
    },
    /// Open a URL whose scheme the user approved.
    OpenUrl {
        /// Who asks.
        extension: String,
        /// The URL.
        url: String,
    },
    /// Put a text on the clipboard.
    Copy {
        /// Who asks.
        extension: String,
        /// The text.
        text: String,
    },
    /// An extension's background instance failed, or an error in it was not caught. Repeated
    /// errors are told once. A failing page shows its error itself.
    Failed {
        /// Which extension.
        extension: String,
        /// What happened.
        message: String,
    },
}

/// Whether an extension runs, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionState {
    /// Its commands and rows are there and its pages can be shown.
    Enabled,
    /// The user has not enabled it.
    Disabled,
    /// An update asks for capabilities the user has not approved; enabling it approves them.
    NeedsApproval,
    /// It cannot run; the text says why.
    Broken(String),
}

/// An extension as the settings screen lists it.
#[derive(Debug, Clone)]
pub struct ExtensionInfo {
    /// Its id.
    pub id: String,
    /// Its manifest, unless that is what is wrong.
    pub manifest: Option<Arc<Manifest>>,
    /// Its directory; none for one built into the app.
    pub dir: Option<PathBuf>,
    /// Whether it runs.
    pub state: ExtensionState,
    /// What the user approved, for one that is enabled or waits for another approval. Its manifest
    /// may ask for [more](crate::Capabilities::beyond).
    pub approved: Option<Capabilities>,
}

impl ExtensionInfo {
    /// Whether it is part of the app, so it can be disabled but not uninstalled.
    pub fn is_builtin(&self) -> bool {
        self.dir.is_none()
    }

    /// The name to show: the manifest's, or else the id.
    pub fn name(&self) -> &str {
        self.manifest.as_ref().map_or(&self.id, |m| &m.name)
    }

    /// The icon, when it is a file.
    pub fn icon_path(&self) -> Option<PathBuf> {
        Some(
            self.dir
                .as_ref()?
                .join(self.manifest.as_ref()?.icon_file()?),
        )
    }
}

/// How an extension that runs is doing, see [`ExtensionHost::health`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// Its background instance failed, and none is started for this long. Until then its commands
    /// fail and it adds nothing to the palette for what is typed.
    pub rests_for: Option<Duration>,
    /// The last error of its background instance since the extension was loaded, until it is
    /// [dismissed](ExtensionHost::dismiss_error).
    pub last_error: Option<String>,
}

/// A file whose content could not be used, see [`ExtensionHost::take_damaged`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamagedFile {
    /// The extension whose settings it had, by id. `None` for the file that says which extensions
    /// are on and what they may do.
    pub extension: Option<String>,
    /// Where it was, where it is now and what is wrong with it.
    pub file: SetAside,
}

/// A palette row and whose it is.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionRow {
    /// The extension's id.
    pub extension: String,
    /// The extension's name, for the row's trailing text.
    pub extension_name: String,
    /// The row.
    pub row: PaletteRow,
    /// Where the query was found in the title, for a row of the manifest. A row the extension made
    /// for the query has none: show it as it is.
    pub matched: Option<FuzzyMatch>,
}

/// The answers to one text in the palette.
#[derive(Debug)]
pub struct PaletteResults {
    /// The matching rows of the manifests, best first.
    pub rows: Vec<ExtensionRow>,
    names: BTreeMap<String, String>,
    answers: Answers,
}

impl PaletteResults {
    /// Whether an extension was asked, so [`PaletteResults::recv`] may give more.
    pub fn is_waiting(&self) -> bool {
        !self.names.is_empty()
    }

    /// Waits for the rows of one extension, which replace those it gave before. `None` once there
    /// is a newer query, or when nobody was asked.
    pub fn recv(&self) -> Option<Vec<ExtensionRow>> {
        self.answers.recv().ok().map(|a| self.rows_of(a))
    }

    /// [`PaletteResults::recv`] without blocking.
    pub async fn next(&self) -> Option<Vec<ExtensionRow>> {
        self.answers
            .recv_async()
            .await
            .ok()
            .map(|a| self.rows_of(a))
    }

    /// [`PaletteResults::recv`] that waits no longer than `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Vec<ExtensionRow>> {
        self.answers
            .recv_timeout(timeout)
            .ok()
            .map(|a| self.rows_of(a))
    }

    fn rows_of(&self, (extension, rows): (String, Vec<PaletteRow>)) -> Vec<ExtensionRow> {
        let name = self.names.get(&extension).cloned().unwrap_or_default();
        rows.into_iter()
            .map(|row| ExtensionRow {
                extension: extension.clone(),
                extension_name: name.clone(),
                row,
                matched: None,
            })
            .collect()
    }
}

struct Inner {
    shared: Arc<Shared>,
    builtins: Vec<(Arc<Manifest>, BuiltIn)>,
    /// Where extensions are installed. Not behind the lock of `store`, which is held for as long as
    /// an installation takes.
    directory: PathBuf,
    /// Also the lock of everything that changes what is loaded.
    store: Mutex<Store>,
    listed: RwLock<Vec<ExtensionInfo>>,
    loaded: RwLock<BTreeMap<String, Arc<Extension>>>,
    /// What each extension keeps, while something uses it: engines of an extension that is not
    /// loaded any more may still.
    data: Mutex<BTreeMap<String, Weak<ExtensionData>>>,
    /// What nobody was told of yet.
    damaged: Mutex<Vec<DamagedFile>>,
    query: AtomicU64,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The registry outlives the host; the commands must not.
        let loaded = self
            .loaded
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for extension in loaded.values() {
            extension.unload();
        }
    }
}

/// The extensions of the app. Clones are the same host; the last one that goes ends the extensions
/// and takes their commands out of the registry, so a registry has one host at a time.
#[derive(Clone)]
pub struct ExtensionHost(Arc<Inner>);

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

impl ExtensionHost {
    /// Opens the store below `paths` and loads the enabled extensions, `builtins` among them.
    /// Contributed commands go to `registry`.
    ///
    /// The first call also adds a panic hook to the process, which is how a panic of an extension
    /// in Rust is noticed. An app with a hook of its own sets it before, or calls the one it
    /// replaces ([`std::panic::take_hook`]).
    pub fn new(
        paths: &Paths,
        registry: CommandRegistry,
        builtins: &[BuiltIn],
    ) -> Result<Self, ExtError> {
        watch_panics();
        let worker = |name| {
            Worker::start(name).map_err(|error| ExtError::Start {
                extension: name.to_owned(),
                reason: error.to_string(),
            })
        };
        let builtins = builtins
            .iter()
            .map(|b| Ok((Arc::new(Manifest::parse(b.manifest)?), *b)))
            .collect::<Result<_, ManifestError>>()?;
        let store = Store::open(paths)?;
        let damaged = store.set_aside().map(|file| DamagedFile {
            extension: None,
            file: file.clone(),
        });
        let host = Self(Arc::new(Inner {
            shared: Arc::new(Shared {
                registry,
                events: Bus::new(),
                changed: Bus::with_capacity(1),
                activity: Bus::with_capacity(1),
                theme: RwLock::default(),
                commands: worker("ext-commands")?,
                runtime: worker("ext-runtime")?,
                saver: worker("ext-settings")?,
            }),
            builtins,
            directory: store.directory().to_path_buf(),
            store: Mutex::new(store),
            listed: RwLock::default(),
            loaded: RwLock::default(),
            data: Mutex::default(),
            damaged: Mutex::new(damaged.into_iter().collect()),
            query: AtomicU64::new(0),
        }));
        host.reload()?;
        Ok(host)
    }

    /// Receives what extensions want from the app. While nobody subscribes, their requests for
    /// notifications, URLs and pages fail.
    pub fn events(&self) -> Receiver<HostEvent> {
        self.0.shared.events.subscribe()
    }

    /// Receives a message after extensions were added, removed, enabled or disabled: read
    /// [`ExtensionHost::extensions`] again then. Several changes may come as one message; none
    /// is lost.
    pub fn changes(&self) -> Receiver<()> {
        self.0.shared.changed.subscribe()
    }

    /// Receives a message after a setting of an extension changed, whoever changed it, and after a
    /// background instance failed: read [`ExtensionHost::settings`] and [`ExtensionHost::health`]
    /// again then. Several of them may come as one message.
    pub fn activity(&self) -> Receiver<()> {
        self.0.shared.activity.subscribe()
    }

    /// How the extension's background instance is doing. All is well for one that is not enabled.
    pub fn health(&self, id: &str) -> Health {
        self.loaded(id).map_or_else(
            |_| Health::default(),
            |extension| Health {
                rests_for: extension.rests_for(),
                last_error: extension.last_error(),
            },
        )
    }

    /// Forgets the last error of the extension's background instance: the user has seen it.
    pub fn dismiss_error(&self, id: &str) {
        if let Ok(extension) = self.loaded(id) {
            extension.dismiss_error();
        }
    }

    /// The damaged files that were set aside since the last call. The user should be told: which
    /// extensions run, or the settings of one, have started over. Look again after a message of
    /// [`Self::changes`].
    pub fn take_damaged(&self) -> Vec<DamagedFile> {
        std::mem::take(&mut *lock(&self.0.damaged))
    }

    /// The directory extensions are installed in. Never blocks.
    pub fn directory(&self) -> PathBuf {
        self.0.directory.clone()
    }

    /// Every extension, the built-in ones first.
    pub fn extensions(&self) -> Vec<ExtensionInfo> {
        read(&self.0.listed).clone()
    }

    /// The extension with this id, running or not.
    pub fn extension(&self, id: &str) -> Option<ExtensionInfo> {
        read(&self.0.listed).iter().find(|i| i.id == id).cloned()
    }

    /// Reads the extensions directory again: loads what is new, unloads what is gone or changed.
    pub fn reload(&self) -> Result<(), ExtError> {
        self.sync(&lock(&self.0.store), None)
    }

    /// Loads one extension's files again, for example while it is developed.
    pub fn restart(&self, id: &str) -> Result<(), ExtError> {
        self.sync(&lock(&self.0.store), Some(id))
    }

    /// Lets the extension run and approves the capabilities its manifest asks for: show the user
    /// [`Capabilities::describe`](crate::Capabilities::describe) before.
    ///
    /// The manifest approved is the one listed now, that is, the one the user was shown; if the
    /// file changed since, the extension needs another approval.
    pub fn enable(&self, id: &str) -> Result<(), ExtError> {
        let mut store = lock(&self.0.store);
        let info = self
            .extension(id)
            .ok_or_else(|| ExtError::NotFound(id.to_owned()))?;
        let Some(manifest) = info.manifest else {
            let ExtensionState::Broken(reason) = info.state else {
                return Err(ExtError::NotFound(id.to_owned()));
            };
            return Err(ManifestError::Json(reason).into());
        };
        if info.dir.is_some() && !runs_scripts() {
            return Err(ExtError::NoRuntime {
                entry: manifest.entry.clone(),
            });
        }
        store.enable(&manifest)?;
        self.sync(&store, None)
    }

    /// Stops the extension: its commands, rows and pages go.
    pub fn disable(&self, id: &str) -> Result<(), ExtError> {
        let mut store = lock(&self.0.store);
        if self.extension(id).is_none() {
            return Err(ExtError::NotFound(id.to_owned()));
        }
        store.disable(id)?;
        self.sync(&store, None)
    }

    /// Copies an extension's folder into the store and returns its manifest. A new one is not
    /// enabled yet. With `replace` it may take the place of an installed version, which keeps its
    /// state unless the new one asks for more capabilities. Blocks while it copies.
    pub fn install(&self, folder: &Path, replace: bool) -> Result<Arc<Manifest>, ExtError> {
        let mut store = lock(&self.0.store);
        let manifest = Manifest::load(folder)?;
        if self.is_builtin(&manifest.id) {
            return Err(ExtError::BuiltIn(manifest.id));
        }
        let manifest = store.install(folder, replace)?;
        self.sync(&store, Some(&manifest.id))?;
        Ok(Arc::new(manifest))
    }

    /// Removes an installed extension, and with `data` its settings and storage: instances that
    /// still run then keep nothing more. Blocks while files are written and removed.
    pub fn uninstall(&self, id: &str, data: bool) -> Result<(), ExtError> {
        let mut store = lock(&self.0.store);
        if self.is_builtin(id) {
            return Err(ExtError::BuiltIn(id.to_owned()));
        }
        self.unload(id);
        let removed = store.uninstall(id).and_then(|()| {
            if !data {
                return Ok(());
            }
            // First, since a page on the screen may be writing.
            let used = lock(&self.0.data).remove(id).and_then(|d| d.upgrade());
            if let Some(used) = used {
                used.discard();
            }
            store.remove_data(id)
        });
        self.sync(&store, None)?;
        removed
    }

    fn is_builtin(&self, id: &str) -> bool {
        self.0.builtins.iter().any(|(m, _)| m.id == id)
    }

    fn unload(&self, id: &str) {
        let old = write(&self.0.loaded).remove(id);
        if let Some(old) = old {
            old.unload();
        }
    }

    /// What the extension keeps: the same for all that use it at one time.
    fn data(&self, store: &Store, id: &str) -> Arc<ExtensionData> {
        let mut used = lock(&self.0.data);
        if let Some(data) = used.get(id).and_then(Weak::upgrade) {
            return data;
        }
        let (data, set_aside) = ExtensionData::open(store.data_dir(id));
        if let Some(file) = set_aside {
            let extension = Some(id.to_owned());
            lock(&self.0.damaged).push(DamagedFile { extension, file });
        }
        let data = Arc::new(data);
        used.insert(id.to_owned(), Arc::downgrade(&data));
        data
    }

    /// Makes what runs match the store. `restart` is loaded anew even when it looks unchanged.
    fn sync(&self, store: &Store, restart: Option<&str>) -> Result<(), ExtError> {
        let mut listed = Vec::new();
        let mut wanted = BTreeMap::new();
        let mut add = |manifest: Arc<Manifest>, source: Source| {
            let dir = source.directory().map(Path::to_path_buf);
            let state = if dir.is_some() && !runs_scripts() {
                ExtensionState::Broken(
                    ExtError::NoRuntime {
                        entry: manifest.entry.clone(),
                    }
                    .to_string(),
                )
            } else {
                match store.status(&manifest, dir.is_none()) {
                    Status::Enabled => {
                        wanted.insert(manifest.id.clone(), (manifest.clone(), source));
                        ExtensionState::Enabled
                    }
                    Status::Disabled => ExtensionState::Disabled,
                    Status::NeedsApproval => ExtensionState::NeedsApproval,
                }
            };
            listed.push(ExtensionInfo {
                id: manifest.id.clone(),
                approved: store.approved(&manifest.id).cloned(),
                manifest: Some(manifest),
                dir,
                state,
            });
        };
        for (manifest, builtin) in &self.0.builtins {
            add(manifest.clone(), Source::BuiltIn(builtin.root));
        }
        let mut broken = Vec::new();
        for found in store.discover()? {
            let result = if self.is_builtin(&found.id) {
                Err(ExtError::BuiltIn(found.id.clone()))
            } else {
                found.manifest
            };
            match result {
                Ok(manifest) => add(Arc::new(manifest), Source::Directory(found.dir)),
                // The built-in one is listed already.
                Err(error @ ExtError::BuiltIn(_)) => {
                    log::warn!("ignoring {}: {error}", found.dir.display());
                }
                Err(error) => broken.push(ExtensionInfo {
                    id: found.id,
                    manifest: None,
                    dir: Some(found.dir),
                    state: ExtensionState::Broken(error.to_string()),
                    approved: None,
                }),
            }
        }
        listed.append(&mut broken);

        let current: Vec<_> = read(&self.0.loaded).values().cloned().collect();
        for old in current {
            let same = restart != Some(old.id())
                && wanted.get(old.id()).is_some_and(|(manifest, source)| {
                    *manifest == old.manifest && source.directory() == old.source.directory()
                });
            if same {
                wanted.remove(old.id());
            } else {
                self.unload(old.id());
            }
        }
        for (id, (manifest, source)) in wanted {
            let data = self.data(store, &id);
            let extension = Extension::new(manifest, source, data, self.0.shared.clone());
            write(&self.0.loaded).insert(id, extension.clone());
            extension.register_commands();
        }
        *write(&self.0.listed) = listed;
        self.0.shared.changed.publish(());
        Ok(())
    }

    pub(crate) fn loaded(&self, id: &str) -> Result<Arc<Extension>, ExtError> {
        read(&self.0.loaded)
            .get(id)
            .cloned()
            .ok_or_else(|| ExtError::NotEnabled(id.to_owned()))
    }

    // Settings.

    /// The values of the extension's settings by key; the declarations are in its manifest.
    pub fn settings(&self, id: &str) -> Result<Map<String, Value>, ExtError> {
        Ok(self.loaded(id)?.settings())
    }

    /// Sets a setting of the extension, or resets it with `None`. The extension is told. The file
    /// is written a moment later on another thread, so this does not block; that it could not be
    /// written is told with [`HostEvent::Failed`].
    pub fn set_setting(&self, id: &str, key: &str, value: Option<Value>) -> Result<(), ExtError> {
        Ok(self.loaded(id)?.set_setting(key, value)?)
    }

    /// Writes the settings that are not written yet. The last host that goes does it, too; an app
    /// calls it when it quits while views may still hold a host. Blocks.
    pub fn save_settings(&self) {
        let extensions: Vec<_> = read(&self.0.loaded).values().cloned().collect();
        for extension in extensions {
            extension.save_settings();
        }
    }

    // Look.

    /// Gives extensions the app's look. [`ExtensionSurface`](crate::ExtensionSurface) calls this
    /// when the GPUI Kit theme changes.
    pub fn set_theme(&self, theme: HostTheme) {
        let data = theme.to_json();
        {
            let mut current = write(&self.0.shared.theme);
            if *current == theme {
                return;
            }
            *current = theme;
        }
        let extensions: Vec<_> = read(&self.0.loaded).values().cloned().collect();
        for extension in extensions {
            extension.broadcast(event::THEME, &data);
        }
    }

    // The palette.

    /// Looks for `text` in the rows of the manifests and asks the extensions that make rows from
    /// what is typed. Returns at once; answers to earlier queries are dropped from now on.
    pub fn query_palette(&self, text: &str) -> PaletteResults {
        let query = self.0.query.fetch_add(1, Ordering::Relaxed) + 1;
        let extensions: Vec<_> = read(&self.0.loaded).values().cloned().collect();
        let (tx, answers) = flume::unbounded();
        let matcher = FuzzyMatcher::new(text);
        let mut rows = Vec::new();
        let mut names = BTreeMap::new();
        for extension in extensions {
            let manifest = &extension.manifest;
            for item in &manifest.palette.items {
                let matched = matcher.matches(&item.title).or_else(|| {
                    // Found by a keyword: nothing in the title to highlight.
                    let score = item
                        .keywords
                        .iter()
                        .filter_map(|word| matcher.matches(word))
                        .map(|m| m.score)
                        .max()?;
                    Some(FuzzyMatch {
                        score,
                        indices: Vec::new(),
                    })
                });
                if let Some(matched) = matched {
                    rows.push(ExtensionRow {
                        extension: manifest.id.clone(),
                        extension_name: manifest.name.clone(),
                        row: PaletteRow {
                            id: item.id.clone(),
                            title: item.title.clone(),
                            subtitle: item.subtitle.clone(),
                            icon: item.icon.clone(),
                            action: item.action.clone(),
                        },
                        matched: Some(matched),
                    });
                }
            }
            if wants_query(manifest, text) {
                names.insert(manifest.id.clone(), manifest.name.clone());
                extension.ask_palette(query, text, tx.clone());
            } else {
                extension.drop_query();
            }
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.matched.as_ref().map(|m| m.score)));
        PaletteResults {
            rows,
            names,
            answers,
        }
    }

    /// Does what choosing the row does.
    pub fn activate(&self, row: &ExtensionRow) -> Result<(), ExtError> {
        let extension = self.loaded(&row.extension)?;
        // The extension may have been updated since it made the row.
        extension
            .manifest
            .check_action(&row.row.action)
            .map_err(|reason| ExtError::Denied {
                extension: row.extension.clone(),
                reason,
            })?;
        match row.row.action.clone() {
            RowAction::Event { data } => extension.deliver(
                event::PALETTE_SELECT,
                json!({ "id": row.row.id, "data": data }),
            ),
            RowAction::Page { page, params } => extension.show(SurfaceKind::Page, &page, params),
            RowAction::Panel { panel, params } => {
                extension.show(SurfaceKind::Panel, &panel, params)
            }
            RowAction::Command { command, args } => {
                let registry = extension.shared.registry.clone();
                let owner = Arc::downgrade(&extension);
                let queued = extension.shared.commands.run(move || {
                    let result = registry.invoke(&Invocation::with_args(command.as_str(), args));
                    if let (Err(error), Some(owner)) = (result, owner.upgrade()) {
                        owner.failed(&error.to_string());
                    }
                });
                if queued { Ok(()) } else { Err(ExtError::Busy) }
            }
            RowAction::Copy { text } => extension.publish(HostEvent::Copy {
                extension: row.extension.clone(),
                text,
            }),
            RowAction::OpenUrl { url } => extension.publish(HostEvent::OpenUrl {
                extension: row.extension.clone(),
                url,
            }),
        }
    }

    /// Stops the background instances that got no event for `idle`; the next one starts them
    /// again. Call it when the palette closes or on a timer.
    pub fn trim_background(&self, idle: Duration) {
        let extensions: Vec<_> = read(&self.0.loaded).values().cloned().collect();
        for extension in extensions {
            extension.trim_background(idle);
        }
    }

    /// An engine that shows `target` without GPUI, for tests of extensions. Keep the connection as
    /// long as the engine runs.
    #[doc(hidden)]
    pub fn engine_config(
        &self,
        target: &Target,
    ) -> Result<(nsh_engine::EngineConfig, Connection), ExtError> {
        let on_panic = OnPanic::new(|message| log::error!("{message}"));
        self.loaded(&target.extension)?.engine_config(
            target.kind,
            &target.id,
            &target.params,
            on_panic,
        )
    }

    /// Whether the extension's background instance runs now.
    pub fn has_background(&self, id: &str) -> bool {
        self.loaded(id).is_ok_and(|e| e.has_background())
    }
}

/// Whether the extension is asked about `text`.
fn wants_query(manifest: &Manifest, text: &str) -> bool {
    let text = text.trim_start();
    let prefixes = &manifest.palette.prefixes;
    manifest.capabilities.palette
        && !text.is_empty()
        && (prefixes.is_empty()
            || prefixes.iter().any(|prefix| {
                text.to_lowercase()
                    .starts_with(&prefix.trim_start().to_lowercase())
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Channel;
    use crate::api::{ErrorCode, Handler, client};
    use crate::manifest::tests::manifest_json;
    use deck_core::command::{Command, CommandError};
    use nsh_core::prelude::*;
    use nsh_core::storage::StorageBackend;

    const TIMEOUT: Duration = Duration::from_secs(20);

    /// An instance that is only a channel: the test makes its calls and sees its events.
    #[derive(Default)]
    struct FakeChannel {
        handler: Mutex<Option<Handler>>,
        events: Mutex<Vec<(String, Value)>>,
        params: Mutex<Map<String, Value>>,
    }

    impl Channel for FakeChannel {
        fn serve(&self, handler: Handler) {
            *lock(&self.handler) = Some(handler);
        }
        fn send(&self, event: &str, data: Value) {
            lock(&self.events).push((event.to_owned(), data));
        }
        fn set_params(&self, params: Map<String, Value>) {
            *lock(&self.params) = params;
        }
    }

    impl FakeChannel {
        fn raw(&self, request: Value) -> Value {
            let (tx, rx) = flume::bounded(1);
            let handler = lock(&self.handler).clone().unwrap();
            handler(request, Box::new(move |answer| tx.send(answer).unwrap()));
            rx.recv_timeout(TIMEOUT).unwrap()
        }
        fn call(&self, method: &str, params: Value) -> Result<Value, ErrorCode> {
            let mut answer = self.raw(json!({ "v": 1, "method": method, "params": params }));
            assert_eq!(answer["v"], 1);
            match answer.get("error") {
                Some(error) => Err(serde_json::from_value(error["code"].clone()).unwrap()),
                None => Ok(answer["result"].take()),
            }
        }
    }

    struct Fixture {
        _root: tempfile::TempDir,
        registry: CommandRegistry,
        host: ExtensionHost,
        channel: Arc<FakeChannel>,
        connection: Connection,
    }

    /// Does what its command's id says, badly.
    #[component]
    fn Clumsy() -> impl IntoElement {
        on_host_event(event::COMMAND, |data| match data["id"].as_str().unwrap() {
            "listener" => panic!("dropped it at once"),
            "task" => drop(spawn(async { panic!("dropped it later") })),
            _ => client::detach(async {
                client::notify("ran", "").await?;
                Ok(Value::Null)
            }),
        });
        view()
    }

    /// A host with one extension, "demo", whose manifest has the fields of `extra`.
    fn fixture(extra: Value) -> Fixture {
        let root = tempfile::tempdir().unwrap();
        let registry = CommandRegistry::new();
        for id in ["soundboard.play", "soundboard.stop-all", "secret.wipe"] {
            let fails = id == "soundboard.play";
            registry.register(
                Command::new(id, id),
                Arc::new(move |i| {
                    if fails {
                        Err(i.invalid_args("no sound"))
                    } else {
                        Ok(())
                    }
                }),
            );
        }
        let manifest = manifest_json(extra).to_string();
        let builtin = BuiltIn {
            manifest: Box::leak(manifest.into_boxed_str()),
            root: nsh_core::element::Root::of::<Clumsy>,
        };
        let paths = Paths::with_root(root.path());
        let host = ExtensionHost::new(&paths, registry.clone(), &[builtin]).unwrap();
        let channel = Arc::new(FakeChannel::default());
        let extension = host.loaded("demo").unwrap();
        let params = extension.params(SurfaceKind::Page, "main", &json!({"a": 1}));
        let connection = extension.connect(channel.clone(), params);
        Fixture {
            _root: root,
            registry,
            host,
            channel,
            connection,
        }
    }

    #[test]
    fn without_capabilities_everything_is_denied() {
        let f = fixture(json!({}));
        let _events = f.host.events();
        for (method, params) in [
            ("commands.invoke", json!({"id": "soundboard.stop-all"})),
            ("commands.invoke", json!({"id": "there.is.none"})),
            ("notifications.show", json!({"title": "Hi"})),
            ("url.open", json!({"url": "https://example.com"})),
            ("palette.respond", json!({"query": 1, "rows": []})),
        ] {
            let result = f.channel.call(method, params);
            assert_eq!(result, Err(ErrorCode::Denied), "{method}");
        }
        assert_eq!(f.channel.call("commands.list", Value::Null), Ok(json!([])));
        let info = f.channel.call("host.info", Value::Null).unwrap();
        assert_eq!(info["capabilities"], json!({}));
        assert_eq!(info["extension"]["id"], "demo");
    }

    #[test]
    fn only_declared_commands_are_listed_and_invoked() {
        let f = fixture(json!({"capabilities": {"commands": ["soundboard.*"]}}));
        let list = f.channel.call("commands.list", Value::Null).unwrap();
        let ids: Vec<_> = list.as_array().unwrap().iter().map(|c| &c["id"]).collect();
        assert_eq!(ids, ["soundboard.play", "soundboard.stop-all"]);
        let invoke = |id: &str| f.channel.call("commands.invoke", json!({ "id": id }));
        assert_eq!(invoke("soundboard.stop-all"), Ok(Value::Null));
        assert_eq!(invoke("soundboard.play"), Err(ErrorCode::Invalid));
        assert_eq!(invoke("soundboard.none"), Err(ErrorCode::NotFound));
        // Extensions from before the soundboard had its name.
        assert_eq!(invoke("soundpad.stop-all"), Ok(Value::Null));
        assert_eq!(invoke("secret.wipe"), Err(ErrorCode::Denied));
    }

    #[test]
    fn malformed_requests_get_errors() {
        let f = fixture(json!({}));
        let code = |request: Value| f.channel.raw(request)["error"]["code"].clone();
        assert_eq!(code(json!(null)), "invalid");
        assert_eq!(code(json!({"method": "host.info"})), "invalid");
        assert_eq!(
            code(json!({"v": 1, "method": "host.info", "x": 1})),
            "invalid"
        );
        assert_eq!(code(json!({"v": 2, "future": true})), "version");
        assert_eq!(code(json!({"v": 1, "method": "fs.read"})), "not_found");
        assert_eq!(code(json!({"v": 1, "method": "settings.get"})), "invalid");
    }

    #[test]
    fn settings_reach_every_instance_and_survive_a_restart() {
        let f = fixture(json!({"settings": [
            {"key": "loud", "title": "Loud", "type": "toggle", "default": true}
        ]}));
        assert_eq!(lock(&f.channel.params)["settings"], json!({"loud": true}));
        assert_eq!(
            lock(&f.channel.params)["surface"]["params"],
            json!({"a": 1})
        );
        let set = |value| {
            f.channel
                .call("settings.set", json!({"key": "loud", "value": value}))
        };
        assert_eq!(set(json!("yes")), Err(ErrorCode::Invalid));
        assert_eq!(set(json!(false)), Ok(Value::Null));
        assert_eq!(set(json!(false)), Ok(Value::Null));
        assert_eq!(
            f.channel.call("settings.get", json!({"key": "other"})),
            Err(ErrorCode::NotFound)
        );
        assert_eq!(
            *lock(&f.channel.events),
            [("deck.settings".to_owned(), json!({"loud": false}))],
            "one event for the one change"
        );
        f.host.restart("demo").unwrap();
        assert_eq!(f.host.settings("demo").unwrap()["loud"], false);
        f.host.set_setting("demo", "loud", None).unwrap();
        assert_eq!(f.host.settings("demo").unwrap()["loud"], true);
    }

    #[test]
    fn notifications_and_links_go_to_the_app_and_are_limited() {
        let f = fixture(json!({"capabilities": {"notifications": true, "open_url": ["https"]}}));
        let show = || f.channel.call("notifications.show", json!({"title": "Hi"}));
        assert_eq!(show(), Err(ErrorCode::Unavailable), "nobody listens yet");
        let events = f.host.events();
        for _ in 0..4 {
            assert_eq!(show(), Ok(Value::Null));
        }
        assert_eq!(show(), Err(ErrorCode::RateLimited));
        let open = |url: &str| f.channel.call("url.open", json!({ "url": url }));
        assert_eq!(open("file:///etc/passwd"), Err(ErrorCode::Denied));
        assert_eq!(open("https://example.com/"), Ok(Value::Null));
        let got: Vec<_> = events.drain().collect();
        assert_eq!(got.len(), 5);
        assert!(matches!(&got[4], HostEvent::OpenUrl { url, .. } if url == "https://example.com/"));
        for _ in 0..4 {
            assert_eq!(open("https://example.com/"), Ok(Value::Null));
        }
        assert_eq!(open("https://example.com/"), Err(ErrorCode::RateLimited));
    }

    #[test]
    fn an_extension_cannot_flood_the_app_with_pages_or_hide_a_change() {
        let f = fixture(json!({
            "pages": [{"id": "main", "title": "Main"}],
            "commands": [
                {"id": "open", "title": "Open", "action": {"type": "page", "page": "main"}}
            ]
        }));
        let (events, changes) = (f.host.events(), f.host.changes());
        let open = Invocation::new("ext.demo.open");
        let shown = (0..100).filter(|_| f.registry.invoke(&open).is_ok());
        assert_eq!(shown.count(), 20);
        // Even a queue that something else filled does not take the place of a change.
        while f.host.0.shared.events.dropped() == 0 {
            let _ = f.host.loaded("demo").unwrap().publish(HostEvent::Copy {
                extension: "demo".to_owned(),
                text: String::new(),
            });
        }
        f.host.disable("demo").unwrap();
        f.host.enable("demo").unwrap();
        assert_eq!(changes.drain().count(), 1, "two changes, one message");
        drop(events);
    }

    #[test]
    fn a_panic_in_the_background_is_told_and_the_next_command_restarts_it() {
        for id in ["listener", "task"] {
            let f = fixture(json!({
                "capabilities": {"notifications": true, "palette": true},
                "commands": [
                    {"id": "listener", "title": "L"},
                    {"id": "task", "title": "T"},
                    {"id": "go", "title": "Go"}
                ]
            }));
            let (events, activity) = (f.host.events(), f.host.activity());
            assert_eq!(f.host.health("demo"), Health::default());
            let invoke = |id: &str| {
                f.registry
                    .invoke(&Invocation::new(format!("ext.demo.{id}").as_str()))
            };
            invoke(id).unwrap();
            let event = events.recv_timeout(TIMEOUT).unwrap();
            assert!(
                matches!(&event, HostEvent::Failed { message, .. } if message.contains("dropped it")),
                "{event:?}"
            );
            // Refused aloud, but a key press in the palette is no reason for a message.
            let refused = invoke("go").unwrap_err().to_string();
            assert!(refused.contains("a moment ago"), "{refused}");
            assert!(f.host.query_palette("x").recv().is_none());
            assert!(events.is_empty());
            assert_eq!(activity.drain().count(), 1);
            let health = f.host.health("demo");
            assert!(health.rests_for.is_some());
            assert!(health.last_error.unwrap().contains("dropped it"));

            std::thread::sleep(crate::extension::RESTART_DELAY);
            let health = f.host.health("demo");
            assert_eq!(health.rests_for, None);
            assert!(health.last_error.is_some(), "what happened is still known");
            f.host.dismiss_error("demo");
            assert_eq!(f.host.health("demo"), Health::default());
            assert_eq!(activity.drain().count(), 1);
            invoke("go").unwrap();
            let event = events.recv_timeout(TIMEOUT).unwrap();
            assert!(
                matches!(&event, HostEvent::Notify { title, .. } if title == "ran"),
                "{event:?}"
            );
        }
    }

    #[test]
    fn the_commands_go_with_the_last_host() {
        let f = fixture(json!({"commands": [{"id": "go", "title": "Go"}]}));
        let clone = f.host.clone();
        drop(f.host);
        assert!(f.registry.get("ext.demo.go").is_some());
        drop(clone);
        assert!(f.registry.get("ext.demo.go").is_none());
        assert_eq!(f.registry.list().len(), 3, "other commands stay");
    }

    #[test]
    fn rows_are_checked_like_calls() {
        let f = fixture(json!({"capabilities": {"palette": true}}));
        let respond = |row: Value| {
            f.channel
                .call("palette.respond", json!({"query": 7, "rows": [row]}))
        };
        for action in [
            json!({"type": "command", "command": "secret.wipe"}),
            json!({"type": "copy", "text": "x"}),
            json!({"type": "open_url", "url": "https://example.com"}),
            json!({"type": "page", "page": "none"}),
        ] {
            let row = json!({"id": "a", "title": "A", "action": action});
            assert_eq!(respond(row), Err(ErrorCode::Denied), "{action}");
        }
        assert_eq!(
            respond(json!({"id": "a", "title": " "})),
            Err(ErrorCode::Invalid)
        );
        assert_eq!(
            respond(json!({"id": "a", "title": "A"})),
            Ok(json!({"shown": false})),
            "nobody asked query 7"
        );
        let many: Vec<_> = (0..21)
            .map(|i| json!({"id": "a", "title": i.to_string()}))
            .collect();
        assert_eq!(
            f.channel
                .call("palette.respond", json!({"query": 7, "rows": many})),
            Err(ErrorCode::Invalid)
        );
    }

    #[test]
    fn commands_come_and_go_with_the_extension() {
        let f = fixture(json!({
            "pages": [{"id": "main", "title": "Main"}],
            "commands": [
                {"id": "open", "title": "Open", "action": {"type": "page", "page": "main"}}
            ]
        }));
        let id = "ext.demo.open";
        let open = Invocation::with_args(id, json!({"x": 1}));
        assert_eq!(f.registry.get(id).unwrap().category, "Demo");
        assert!(matches!(
            f.registry.invoke(&open),
            Err(CommandError::Failed(_))
        ));
        let events = f.host.events();
        f.registry.invoke(&open).unwrap();
        assert_eq!(
            events.try_recv(),
            Ok(HostEvent::Show(Target {
                params: json!({"x": 1}),
                ..Target::page("demo", "main")
            }))
        );
        // Its own command needs no capability.
        assert_eq!(
            f.channel.call("commands.invoke", json!({ "id": id })),
            Ok(Value::Null)
        );

        f.host.disable("demo").unwrap();
        assert!(f.registry.get(id).is_none());
        assert_eq!(f.registry.list().len(), 3, "other commands stay");
        assert_eq!(
            f.channel.call("host.info", Value::Null),
            Err(ErrorCode::Unavailable)
        );
        assert_eq!(
            f.host.extension("demo").unwrap().state,
            ExtensionState::Disabled
        );
        f.host.enable("demo").unwrap();
        assert!(f.registry.get(id).is_some());
        assert!(matches!(
            f.host.uninstall("demo", true),
            Err(ExtError::BuiltIn(_))
        ));
    }

    #[test]
    fn theme_changes_are_sent_once_and_only_while_connected() {
        let f = fixture(json!({}));
        let theme = HostTheme {
            dark: true,
            ..HostTheme::default()
        };
        f.host.set_theme(theme.clone());
        f.host.set_theme(theme.clone());
        let events: Vec<_> = lock(&f.channel.events).drain(..).collect();
        assert_eq!(events, [("deck.theme".to_owned(), theme.to_json())]);
        drop(f.connection);
        f.host.set_theme(HostTheme::default());
        assert!(lock(&f.channel.events).is_empty());
    }

    #[test]
    fn manifest_rows_are_found_and_activated() {
        let f = fixture(json!({
            "capabilities": {"clipboard": true},
            "palette": {"items": [
                {"id": "a", "title": "Lorem ipsum", "keywords": ["filler"],
                 "action": {"type": "copy", "text": "Lorem"}},
                {"id": "b", "title": "Other", "action": {"type": "copy", "text": "o"}}
            ]}
        }));
        let results = f.host.query_palette("fill");
        assert!(!results.is_waiting());
        assert!(results.recv().is_none(), "nobody is asked");
        let [row] = &results.rows[..] else { panic!() };
        assert_eq!(
            (row.row.id.as_str(), row.extension_name.as_str()),
            ("a", "Demo")
        );
        assert_eq!(f.host.query_palette("").rows.len(), 2);
        let events = f.host.events();
        f.host.activate(row).unwrap();
        assert!(matches!(events.recv(), Ok(HostEvent::Copy { text, .. }) if text == "Lorem"));

        let mut forged = row.clone();
        forged.row.action = RowAction::Command {
            command: "secret.wipe".to_owned(),
            args: Value::Null,
        };
        assert!(matches!(
            f.host.activate(&forged),
            Err(ExtError::Denied { .. })
        ));
    }

    fn color_tools() -> (tempfile::TempDir, CommandRegistry, ExtensionHost) {
        let root = tempfile::tempdir().unwrap();
        let registry = CommandRegistry::new();
        let paths = Paths::with_root(root.path());
        let builtins = [crate::color_tools::BUILT_IN];
        let host = ExtensionHost::new(&paths, registry.clone(), &builtins).unwrap();
        (root, registry, host)
    }

    #[test]
    fn a_background_engine_answers_the_palette() {
        let (_root, _, host) = color_tools();
        assert!(!host.query_palette("hello").is_waiting(), "not its prefix");
        assert!(
            !host.has_background("color-tools"),
            "started only when needed"
        );

        let old = host.query_palette("#22c5");
        let results = host.query_palette("#22c55e");
        assert!(results.is_waiting());
        let rows = results.recv_timeout(TIMEOUT).expect("an answer");
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[1].row.title, "rgb(34, 197, 94)");
        assert_eq!(rows[1].extension_name, "Color Tools");
        assert!(old.recv().is_none(), "the older query is over");

        host.set_setting("color-tools", "uppercase", Some(json!(true)))
            .unwrap();
        let rows = host.query_palette("#22c55e").recv_timeout(TIMEOUT).unwrap();
        assert_eq!(rows[0].row.title, "#22C55E", "it heard of the setting");

        host.trim_background(Duration::from_secs(60));
        assert!(host.has_background("color-tools"));
        host.trim_background(Duration::ZERO);
        assert!(!host.has_background("color-tools"));
    }

    #[test]
    fn a_changed_setting_is_told_once() {
        let (_root, _, host) = color_tools();
        let (activity, changes) = (host.activity(), host.changes());
        let set = |on: bool| {
            let value = Some(json!(on));
            host.set_setting("color-tools", "uppercase", value).unwrap();
        };
        set(false);
        assert!(activity.is_empty(), "it was off");
        set(true);
        assert_eq!(activity.drain().count(), 1);
        assert!(changes.is_empty(), "the extension is the same");
    }

    #[test]
    fn many_changes_of_a_setting_are_one_write() {
        let (root, _, host) = color_tools();
        let file = root
            .path()
            .join("data/extension-data/color-tools/settings.json");
        let set = |on: bool| {
            let value = Some(json!(on));
            host.set_setting("color-tools", "uppercase", value).unwrap();
        };
        for i in 0..200 {
            set(i % 2 == 0);
        }
        set(true);
        assert!(!file.exists(), "nothing is written on the thread that sets");
        assert_eq!(host.settings("color-tools").unwrap()["uppercase"], true);
        let end = std::time::Instant::now() + TIMEOUT;
        while !std::fs::read_to_string(&file).is_ok_and(|text| text.contains("true")) {
            assert!(std::time::Instant::now() < end, "it is never written");
            std::thread::sleep(Duration::from_millis(20));
        }
        // What was changed last is not lost with the host.
        set(false);
        drop(host);
        assert!(std::fs::read_to_string(&file).unwrap().contains("false"));
    }

    #[test]
    fn settings_that_cannot_be_written_are_told_of() {
        let (root, _, host) = color_tools();
        let events = host.events();
        std::fs::write(root.path().join("data/extension-data/color-tools"), "").unwrap();
        host.set_setting("color-tools", "uppercase", Some(json!(true)))
            .unwrap();
        let event = events.recv_timeout(TIMEOUT).unwrap();
        assert!(
            matches!(&event, HostEvent::Failed { message, .. } if message.contains("not saved")),
            "{event:?}"
        );
    }

    #[test]
    fn the_directory_is_known_while_something_is_installed() {
        let (root, _, host) = color_tools();
        let _installing = lock(&host.0.store);
        assert_eq!(host.directory(), root.path().join("data/extensions"));
    }

    #[test]
    fn a_background_command_uses_storage_and_notifies() {
        let (root, registry, host) = color_tools();
        let events = host.events();
        registry
            .invoke(&Invocation::new("ext.color-tools.random"))
            .unwrap();
        let event = events.recv_timeout(TIMEOUT).unwrap();
        let HostEvent::Notify { body, .. } = event else {
            panic!("{event:?}");
        };
        assert!(body.starts_with('#'), "{body}");
        // Every instance has this same storage.
        let data = &host.loaded("color-tools").unwrap().data;
        assert_eq!(data.load().unwrap()["saved"], format!("[\"{body}\"]"));
        assert_eq!(
            data.storage_dir(),
            root.path().join("data/extension-data/color-tools/nsh")
        );
    }

    #[cfg(not(feature = "tsx"))]
    #[test]
    fn without_the_runtime_an_installed_extension_says_why_it_does_not_run() {
        let (_root, _, host) = color_tools();
        let source = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("manifest.json"),
            manifest_json(json!({})).to_string(),
        )
        .unwrap();
        std::fs::write(source.path().join("App.tsx"), "").unwrap();
        host.install(source.path(), false).unwrap();
        let ExtensionState::Broken(reason) = host.extension("demo").unwrap().state else {
            panic!();
        };
        assert!(reason.contains("tsx"), "{reason}");
        assert!(matches!(
            host.enable("demo"),
            Err(ExtError::NoRuntime { .. })
        ));
    }
}
