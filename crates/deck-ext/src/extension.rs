//! One running extension: its settings, its connected instances and its background instance.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use deck_core::bus::Bus;
use deck_core::command::{CommandError, CommandRegistry};
use flume::{Receiver, Sender};
use nsh_core::ApproxTextEngine;
use nsh_core::storage::StorageChange;
use nsh_engine::{
    AppError, Engine, EngineConfig, EngineContext, FileStorage, HostChannel, MountSink,
    StorageBackend,
};
use serde_json::{Map, Value, json};

use crate::api::{API_VERSION, Channel, Dispatcher, PaletteRow, event};
use crate::code::Source;
use crate::error::ExtError;
use crate::host::{HostEvent, SurfaceKind, Target};
use crate::manifest::{CommandAction, Manifest};
use crate::settings::{SettingError, Values};
use crate::theme::HostTheme;

/// How long a background instance that failed stays down, so that a broken extension is not
/// compiled again at each key press.
const RESTART_DELAY: Duration = Duration::from_secs(5);
const NOTICE_WINDOW: Duration = Duration::from_secs(10);
const NOTICES_PER_WINDOW: usize = 5;
const MAX_JOBS: usize = 64;

/// A lock whose holder panicked still guards usable data: every write below is one assignment.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Job = Box<dyn FnOnce() + Send>;

/// A thread that runs jobs in order. It ends when the worker is dropped.
pub(crate) struct Worker(Sender<Job>);

impl Worker {
    pub(crate) fn start(name: &str) -> std::io::Result<Self> {
        let (tx, rx) = flume::bounded::<Job>(MAX_JOBS);
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                for job in rx {
                    // A command handler that panics must not take the others with it.
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                        log::error!("a job of an extension panicked");
                    }
                }
            })?;
        Ok(Self(tx))
    }

    /// Queues `job`; false when too many wait already.
    #[must_use]
    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) -> bool {
        self.0.try_send(Box::new(job)).is_ok()
    }
}

/// What all extensions of a host share.
pub(crate) struct Shared {
    pub(crate) registry: CommandRegistry,
    pub(crate) events: Bus<HostEvent>,
    pub(crate) theme: RwLock<HostTheme>,
    /// Invokes commands for extensions. Apart from `runtime`, so a slow one delays no event.
    pub(crate) commands: Worker,
    /// Starts background instances and sends them events.
    pub(crate) runtime: Worker,
}

/// What an instance written in Rust reads as TSX does `host.params`.
#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchParams(pub(crate) Map<String, Value>);

struct Background {
    engine: Engine,
    channel: HostChannel,
    failed: Arc<AtomicBool>,
    used: Instant,
    _connection: Connection,
}

#[derive(Default)]
struct BackgroundSlot {
    running: Option<Background>,
    failed_at: Option<Instant>,
}

struct Instance {
    key: u64,
    channel: Arc<dyn Channel>,
}

struct PendingQuery {
    id: u64,
    rows: Sender<(String, Vec<PaletteRow>)>,
}

pub(crate) struct Extension {
    pub(crate) manifest: Arc<Manifest>,
    pub(crate) source: Source,
    pub(crate) shared: Arc<Shared>,
    data_dir: PathBuf,
    values: Mutex<Values>,
    storage: OnceLock<Arc<dyn StorageBackend>>,
    instances: Mutex<Vec<Instance>>,
    next_key: AtomicU64,
    query: Mutex<Option<PendingQuery>>,
    notices: Mutex<VecDeque<Instant>>,
    background: Mutex<BackgroundSlot>,
    unloaded: AtomicBool,
}

impl Extension {
    pub(crate) fn new(
        manifest: Arc<Manifest>,
        source: Source,
        data_dir: PathBuf,
        shared: Arc<Shared>,
    ) -> Arc<Self> {
        Arc::new(Self {
            values: Mutex::new(Values::open(data_dir.join("settings.json"))),
            manifest,
            source,
            shared,
            data_dir,
            storage: OnceLock::new(),
            instances: Mutex::default(),
            next_key: AtomicU64::new(0),
            query: Mutex::default(),
            notices: Mutex::default(),
            background: Mutex::default(),
            unloaded: AtomicBool::new(false),
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.manifest.id
    }

    pub(crate) fn is_unloaded(&self) -> bool {
        self.unloaded.load(Ordering::Acquire)
    }

    /// Adds the contributed commands to the registry.
    pub(crate) fn register_commands(self: &Arc<Self>) {
        for (command, spec) in self.manifest.deck_commands() {
            let (id, action) = (spec.id.clone(), spec.action.clone());
            let extension = Arc::downgrade(self);
            self.shared.registry.register(
                command,
                Arc::new(move |invocation| {
                    let extension = extension
                        .upgrade()
                        .filter(|e| !e.is_unloaded())
                        .ok_or_else(|| CommandError::NotFound(invocation.command.clone()))?;
                    let args = invocation.args.clone();
                    let done = match &action {
                        CommandAction::Event => {
                            extension.deliver(event::COMMAND, json!({ "id": id, "args": args }))
                        }
                        CommandAction::Page { page } => {
                            extension.show(SurfaceKind::Page, page, args)
                        }
                        CommandAction::Panel { panel } => {
                            extension.show(SurfaceKind::Panel, panel, args)
                        }
                    };
                    done.map_err(CommandError::failed)
                }),
            );
        }
    }

    /// Ends the extension: its commands go, its instances get no more answers.
    pub(crate) fn unload(&self) {
        self.unloaded.store(true, Ordering::Release);
        self.shared
            .registry
            .unregister_prefix(&self.manifest.command_prefix());
        *lock(&self.query) = None;
        self.stop_background();
    }

    /// Asks the app to show a page or panel.
    pub(crate) fn show(&self, kind: SurfaceKind, id: &str, params: Value) -> Result<(), ExtError> {
        self.publish(HostEvent::Show(Target {
            extension: self.id().to_owned(),
            kind,
            id: id.to_owned(),
            params,
        }))
    }

    /// Hands the event to the app; an error when nothing there listens.
    pub(crate) fn publish(&self, event: HostEvent) -> Result<(), ExtError> {
        if self.shared.events.publish(event) == 0 {
            return Err(ExtError::NobodyListens);
        }
        Ok(())
    }

    /// Whether one more notification may be shown now.
    pub(crate) fn take_notice(&self, now: Instant) -> bool {
        let mut notices = lock(&self.notices);
        while notices
            .front()
            .is_some_and(|at| now.duration_since(*at) >= NOTICE_WINDOW)
        {
            notices.pop_front();
        }
        let allowed = notices.len() < NOTICES_PER_WINDOW;
        if allowed {
            notices.push_back(now);
        }
        allowed
    }

    // Settings.

    pub(crate) fn settings(&self) -> Map<String, Value> {
        lock(&self.values).all(&self.manifest.settings)
    }

    pub(crate) fn setting(&self, key: &str) -> Result<Value, SettingError> {
        lock(&self.values).get(&self.manifest.settings, key)
    }

    /// Sets a setting, or resets it with `None`, and tells every instance.
    pub(crate) fn set_setting(&self, key: &str, value: Option<Value>) -> Result<(), SettingError> {
        // The event is sent under the lock, so that instances see changes in their order.
        let mut values = lock(&self.values);
        if values.set(&self.manifest.settings, key, value)? {
            let all = values.all(&self.manifest.settings);
            self.broadcast(event::SETTINGS, &Value::Object(all));
        }
        Ok(())
    }

    // Instances.

    pub(crate) fn broadcast(&self, event: &str, data: &Value) {
        for instance in lock(&self.instances).iter() {
            instance.channel.send(event, data.clone());
        }
    }

    /// What an instance finds in `host.params`.
    pub(crate) fn params(&self, kind: SurfaceKind, id: &str, params: &Value) -> Map<String, Value> {
        let theme = self
            .shared
            .theme
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .to_json();
        let params = json!({
            "api": API_VERSION,
            "surface": { "kind": kind, "id": id, "params": params },
            "extension": {
                "id": self.manifest.id,
                "name": self.manifest.name,
                "version": self.manifest.version,
            },
            "settings": self.settings(),
            "theme": theme,
        });
        match params {
            Value::Object(params) => params,
            _ => Map::new(),
        }
    }

    /// Serves the host API on `channel` and sends it the extension's events until the connection
    /// is dropped.
    pub(crate) fn connect(
        self: &Arc<Self>,
        channel: Arc<dyn Channel>,
        params: Map<String, Value>,
    ) -> Connection {
        channel.set_params(params);
        let dispatcher = Dispatcher::new(self);
        channel.serve(Arc::new(move |request, reply| {
            dispatcher.dispatch(&request, reply);
        }));
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        lock(&self.instances).push(Instance { key, channel });
        Connection {
            extension: Arc::downgrade(self),
            key,
        }
    }

    /// Where the extension's `nsh/storage` is. One store for all instances, so that they see each
    /// other's writes.
    pub(crate) fn storage(&self) -> (PathBuf, Arc<dyn StorageBackend>) {
        let dir = self.data_dir.join("nsh");
        let storage = self
            .storage
            .get_or_init(|| FileStorage::open(dir.clone()))
            .clone();
        (dir, storage)
    }

    /// Empties the storage before its files are removed. Engines that are still stopping hold it
    /// and write it once more on their way out: what they write is empty then.
    pub(crate) fn clear_storage(&self) {
        if let Some(storage) = self.storage.get()
            && let Err(error) = storage.write(StorageChange::Clear)
        {
            log::warn!("extension {}: clearing its storage: {error}", self.id());
        }
    }

    // The palette.

    /// Asks the extension for rows. The answers go to `rows` until the next query.
    pub(crate) fn ask_palette(
        self: &Arc<Self>,
        query: u64,
        text: &str,
        rows: Sender<(String, Vec<PaletteRow>)>,
    ) {
        *lock(&self.query) = Some(PendingQuery { id: query, rows });
        let data = json!({ "query": query, "text": text });
        if let Err(error) = self.deliver(event::PALETTE_QUERY, data) {
            log::warn!("extension {}: palette query: {error}", self.id());
            self.drop_query();
        }
    }

    pub(crate) fn drop_query(&self) {
        *lock(&self.query) = None;
    }

    /// Passes rows on; false when `query` is not the current one any more.
    pub(crate) fn answer_palette(&self, query: u64, rows: Vec<PaletteRow>) -> bool {
        lock(&self.query)
            .as_ref()
            .filter(|pending| pending.id == query)
            .is_some_and(|pending| pending.rows.send((self.id().to_owned(), rows)).is_ok())
    }

    // The background instance.

    /// Sends an event to the background instance, starting it if needed. Returns at once: what
    /// goes wrong later is reported with [`HostEvent::Failed`].
    pub(crate) fn deliver(
        self: &Arc<Self>,
        event: &'static str,
        data: Value,
    ) -> Result<(), ExtError> {
        let extension = Arc::downgrade(self);
        let queued = self.shared.runtime.run(move || {
            let Some(extension) = Weak::upgrade(&extension) else {
                return;
            };
            if let Err(error) = extension.deliver_now(event, data) {
                extension.failed(&error.to_string());
            }
        });
        if queued { Ok(()) } else { Err(ExtError::Busy) }
    }

    fn deliver_now(self: &Arc<Self>, event: &str, data: Value) -> Result<(), ExtError> {
        let mut slot = lock(&self.background);
        // Under the lock: `unload` sets the flag before it takes the lock to stop the engine.
        if self.is_unloaded() {
            return Ok(());
        }
        if let Some(dead) = slot.running.take_if(|b| b.failed.load(Ordering::Acquire)) {
            stop(dead);
            slot.failed_at = Some(Instant::now());
        }
        if slot.running.is_none() {
            if slot
                .failed_at
                .is_some_and(|at| at.elapsed() < RESTART_DELAY)
            {
                self.drop_query();
                return Ok(());
            }
            match self.start_background() {
                Ok(background) => {
                    slot.running = Some(background);
                    slot.failed_at = None;
                }
                Err(error) => {
                    slot.failed_at = Some(Instant::now());
                    drop(slot);
                    self.drop_query();
                    return Err(error);
                }
            }
        }
        if let Some(background) = &mut slot.running {
            background.used = Instant::now();
            Channel::send(&background.channel, event, data);
        }
        Ok(())
    }

    fn start_background(self: &Arc<Self>) -> Result<Background, ExtError> {
        let (config, connection) = self.engine_config(SurfaceKind::Background, "", &Value::Null)?;
        let channel = config.host.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let sink = BackgroundSink {
            extension: Arc::downgrade(self),
            failed: failed.clone(),
        };
        let engine =
            Engine::start(config, || ApproxTextEngine, sink).map_err(|error| ExtError::Start {
                extension: self.id().to_owned(),
                reason: error.to_string(),
            })?;
        Ok(Background {
            engine,
            channel,
            failed,
            used: Instant::now(),
            _connection: connection,
        })
    }

    /// An engine for a new instance, connected to this extension. Reads and compiles the code.
    pub(crate) fn engine_config(
        self: &Arc<Self>,
        kind: SurfaceKind,
        id: &str,
        params: &Value,
    ) -> Result<(EngineConfig, Connection), ExtError> {
        let program = self.source.load(&self.manifest)?;
        let channel = HostChannel::new();
        let params = self.params(kind, id, params);
        let mut config = EngineConfig::new(program.into_app(&self.manifest));
        config.ui_sets = crate::ui_sets();
        config.host = channel.clone();
        config.context = EngineContext::default().with(LaunchParams(params.clone()));
        let (dir, storage) = self.storage();
        config.data_dir = Some(dir);
        config.storage = Some(storage);
        #[cfg(feature = "tsx")]
        {
            config.network = Some(nsh_engine::net::network());
        }
        let connection = self.connect(Arc::new(channel), params);
        Ok((config, connection))
    }

    pub(crate) fn has_background(&self) -> bool {
        lock(&self.background).running.is_some()
    }

    pub(crate) fn stop_background(&self) {
        if let Some(background) = lock(&self.background).running.take() {
            stop(background);
        }
    }

    /// Stops the background instance when it got no event for `idle`.
    pub(crate) fn trim_background(&self, idle: Duration) {
        let mut slot = lock(&self.background);
        if let Some(background) = slot.running.take_if(|b| b.used.elapsed() >= idle) {
            stop(background);
        }
    }

    pub(crate) fn failed(&self, message: &str) {
        log::warn!("extension {}: {message}", self.id());
        self.shared.events.publish(HostEvent::Failed {
            extension: self.id().to_owned(),
            message: message.to_owned(),
        });
    }
}

impl Drop for Extension {
    fn drop(&mut self) {
        // The last reference may be the one a handler holds on the engine's own thread.
        self.stop_background();
    }
}

/// Stops an engine without waiting: dropping it joins its thread, which must not happen on that
/// thread nor on the main one.
fn stop(background: Background) {
    let stopped = std::thread::Builder::new()
        .name("ext-stop".to_owned())
        .spawn(move || drop(background.engine));
    if let Err(error) = stopped {
        log::error!("cannot stop an extension's engine on a thread: {error}");
    }
}

/// Shows nothing and listens for errors.
struct BackgroundSink {
    extension: Weak<Extension>,
    failed: Arc<AtomicBool>,
}

impl MountSink for BackgroundSink {
    fn submit(&self, _: nsh_core::MountBatch) {}

    fn report(&self, error: &AppError) {
        if error.is_fatal() {
            self.failed.store(true, Ordering::Release);
        }
        if let Some(extension) = self.extension.upgrade() {
            if error.is_fatal() {
                extension.drop_query();
            }
            extension.failed(&error.message);
        }
    }
}

/// An instance's place in the extension, taken away when it is dropped.
pub struct Connection {
    extension: Weak<Extension>,
    key: u64,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(extension) = self.extension.upgrade() {
            lock(&extension.instances).retain(|i| i.key != self.key);
        }
    }
}

/// The receiving half of palette answers, see [`Extension::ask_palette`].
pub(crate) type Answers = Receiver<(String, Vec<PaletteRow>)>;
