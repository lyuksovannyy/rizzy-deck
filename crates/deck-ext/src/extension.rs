//! One running extension: its settings, its connected instances and its background instance.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use deck_core::bus::Bus;
use deck_core::command::{CommandError, CommandRegistry};
use flume::{Receiver, Sender};
use nsh_core::ApproxTextEngine;
use nsh_engine::{AppError, Engine, EngineConfig, HostChannel, MountSink};
use serde_json::{Map, Value, json};

use crate::api::{API_VERSION, Channel, Dispatcher, PaletteRow, event};
use crate::code::{OnPanic, Source};
use crate::data::ExtensionData;
use crate::error::ExtError;
use crate::host::{HostEvent, SurfaceKind, Target};
use crate::limit::RateLimit;
use crate::manifest::{CommandAction, Manifest};
use crate::settings::SettingError;
use crate::theme::HostTheme;

/// How long a background instance that failed stays down, so that a broken extension is not
/// compiled again at each key press.
pub(crate) const RESTART_DELAY: Duration = Duration::from_secs(5);
/// What an extension does by itself is limited: every subscriber of the app's events has a queue
/// of bounded length, which one extension must not fill.
const WINDOW: Duration = Duration::from_secs(10);
const MAX_NOTICES: usize = 5;
const MAX_LINKS: usize = 5;
/// More, since a person holding a shortcut also counts.
const MAX_SHOWN: usize = 20;
const MAX_FAILURES: usize = 5;
/// A background instance with more uncaught errors than this in a [`WINDOW`] is stopped.
const MAX_ERRORS: usize = 20;
const MAX_JOBS: usize = 64;
/// Settings are written this long after a change, so that dragging a slider is one write.
const SAVE_DELAY: Duration = Duration::from_millis(300);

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
    /// That the extensions changed. Apart from `events`, and one message long: a subscriber with
    /// one waiting has nothing to gain from a second, and nothing else can take its place.
    pub(crate) changed: Bus<()>,
    /// That a setting changed or a background instance failed. Apart from `changed`, which makes
    /// surfaces look for another version of their extension.
    pub(crate) activity: Bus<()>,
    pub(crate) theme: RwLock<HostTheme>,
    /// Invokes commands for extensions. Apart from `runtime`, so a slow one delays no event.
    pub(crate) commands: Worker,
    /// Starts background instances and sends them events.
    pub(crate) runtime: Worker,
    /// Writes settings.
    pub(crate) saver: Worker,
}

struct Background {
    engine: Engine,
    channel: HostChannel,
    /// Set once it failed or was stopped.
    failed: Arc<OnceLock<Instant>>,
    used: Instant,
    _connection: Connection,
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
    pub(crate) data: Arc<ExtensionData>,
    instances: Mutex<Vec<Instance>>,
    next_key: AtomicU64,
    query: Mutex<Option<PendingQuery>>,
    pub(crate) notices: RateLimit,
    pub(crate) links: RateLimit,
    shown: RateLimit,
    failures: RateLimit,
    background: Mutex<Option<Background>>,
    /// When a background instance failed or did not start, the last time. Not in `background`,
    /// whose lock is held while one starts.
    failed_at: Mutex<Option<Instant>>,
    /// What the background instance reported last, for the list of extensions.
    last_error: Mutex<Option<String>>,
    unloaded: AtomicBool,
    /// Whether its settings are going to be written.
    saving: AtomicBool,
}

impl Extension {
    pub(crate) fn new(
        manifest: Arc<Manifest>,
        source: Source,
        data: Arc<ExtensionData>,
        shared: Arc<Shared>,
    ) -> Arc<Self> {
        Arc::new(Self {
            manifest,
            source,
            shared,
            data,
            instances: Mutex::default(),
            next_key: AtomicU64::new(0),
            query: Mutex::default(),
            notices: RateLimit::new(MAX_NOTICES, WINDOW),
            links: RateLimit::new(MAX_LINKS, WINDOW),
            shown: RateLimit::new(MAX_SHOWN, WINDOW),
            failures: RateLimit::new(MAX_FAILURES, WINDOW),
            background: Mutex::default(),
            failed_at: Mutex::default(),
            last_error: Mutex::default(),
            unloaded: AtomicBool::new(false),
            saving: AtomicBool::new(false),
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
                        // The extension may be the one that invokes it.
                        CommandAction::Page { .. } | CommandAction::Panel { .. }
                            if !extension.shown.take(Instant::now()) =>
                        {
                            Err(ExtError::RateLimited(extension.id().to_owned()))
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

    /// Ends the extension: its commands go, its instances get no more answers. Blocks while its
    /// settings are written, if they have to be.
    pub(crate) fn unload(&self) {
        self.unloaded.store(true, Ordering::Release);
        self.shared
            .registry
            .unregister_prefix(&self.manifest.command_prefix());
        *lock(&self.query) = None;
        self.stop_background();
        self.save_settings();
    }

    /// Writes what is not written yet of its settings. Blocks.
    pub(crate) fn save_settings(&self) {
        if let Err(error) = self.data.save_settings() {
            // The next change tries again.
            self.failed(&format!("its settings were not saved: {error}"));
        }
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

    // Settings.

    pub(crate) fn settings(&self) -> Map<String, Value> {
        self.data.values().all(&self.manifest.settings)
    }

    pub(crate) fn setting(&self, key: &str) -> Result<Value, SettingError> {
        self.data.values().get(&self.manifest.settings, key)
    }

    /// Sets a setting, or resets it with `None`, and tells every instance. The file is written a
    /// moment later, on another thread.
    pub(crate) fn set_setting(
        self: &Arc<Self>,
        key: &str,
        value: Option<Value>,
    ) -> Result<(), SettingError> {
        // The event is sent under the lock, so that instances see changes in their order.
        let mut values = self.data.values();
        let changed = values.set(&self.manifest.settings, key, value)?;
        // A write that is still to come takes this change along.
        let write = values.is_unsaved() && !self.saving.swap(true, Ordering::AcqRel);
        if changed {
            let all = values.all(&self.manifest.settings);
            self.broadcast(event::SETTINGS, &Value::Object(all));
        }
        drop(values);
        if write {
            self.save_soon();
        }
        if changed {
            self.shared.activity.publish(());
        }
        Ok(())
    }

    /// Writes the settings after a moment. `saving` is set until then.
    fn save_soon(self: &Arc<Self>) {
        let extension = self.clone();
        let queued = self.shared.saver.run(move || {
            std::thread::sleep(SAVE_DELAY);
            extension.saving.store(false, Ordering::Release);
            extension.save_settings();
        });
        if !queued {
            self.saving.store(false, Ordering::Release);
            self.save_settings();
        }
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
            // Not at each key press: that it failed was reported when it did.
            if !matches!(error, ExtError::Resting(_)) {
                log::warn!("extension {}: palette query: {error}", self.id());
            }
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
    /// goes wrong later is reported with [`HostEvent::Failed`], except that a palette query for an
    /// instance that is not started yet is dropped quietly.
    pub(crate) fn deliver(
        self: &Arc<Self>,
        event: &'static str,
        data: Value,
    ) -> Result<(), ExtError> {
        if self.is_resting() {
            return Err(ExtError::Resting(self.id().to_owned()));
        }
        let extension = Arc::downgrade(self);
        let queued = self.shared.runtime.run(move || {
            let Some(extension) = Weak::upgrade(&extension) else {
                return;
            };
            if let Err(error) = extension.deliver_now(event, data) {
                let query = event == event::PALETTE_QUERY;
                if query {
                    extension.drop_query();
                }
                if !(query && matches!(error, ExtError::Resting(_))) {
                    extension.failed(&error.to_string());
                }
            }
        });
        if queued { Ok(()) } else { Err(ExtError::Busy) }
    }

    /// Whether an instance failed so recently that none is started yet.
    fn is_resting(&self) -> bool {
        self.rests_for().is_some()
    }

    /// How long no background instance is started yet, because one failed.
    pub(crate) fn rests_for(&self) -> Option<Duration> {
        let left = RESTART_DELAY.checked_sub(lock(&self.failed_at).as_ref()?.elapsed())?;
        (!left.is_zero()).then_some(left)
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        lock(&self.last_error).clone()
    }

    /// Forgets the last error, which the user has seen.
    pub(crate) fn dismiss_error(&self) {
        if lock(&self.last_error).take().is_some() {
            self.shared.activity.publish(());
        }
    }

    /// Stops the background instance if it failed.
    fn reap(&self) {
        if let Some(dead) = lock(&self.background).take_if(|b| b.failed.get().is_some()) {
            stop(dead);
        }
    }

    fn deliver_now(self: &Arc<Self>, event: &str, data: Value) -> Result<(), ExtError> {
        let mut slot = lock(&self.background);
        // Under the lock: `unload` sets the flag before it takes the lock to stop the engine.
        if self.is_unloaded() {
            return Ok(());
        }
        if let Some(dead) = slot.take_if(|b| b.failed.get().is_some()) {
            stop(dead);
        }
        if slot.is_none() {
            if self.is_resting() {
                return Err(ExtError::Resting(self.id().to_owned()));
            }
            let started = self.start_background();
            if started.is_err() {
                *lock(&self.failed_at) = Some(Instant::now());
            }
            *slot = Some(started?);
        }
        if let Some(background) = &mut *slot {
            background.used = Instant::now();
            Channel::send(&background.channel, event, data);
        }
        Ok(())
    }

    fn start_background(self: &Arc<Self>) -> Result<Background, ExtError> {
        let failed = Arc::new(OnceLock::new());
        let watch = Arc::new(Watch {
            extension: Arc::downgrade(self),
            failed: failed.clone(),
            errors: RateLimit::new(MAX_ERRORS, WINDOW),
            last: Mutex::default(),
        });
        let on_panic = watch.clone();
        let (config, connection) = self.engine_config(
            SurfaceKind::Background,
            "",
            &Value::Null,
            OnPanic::new(move |message| on_panic.fatal(&message)),
        )?;
        let channel = config.host.clone();
        let engine =
            Engine::start(config, || ApproxTextEngine, BackgroundSink(watch)).map_err(|error| {
                ExtError::Start {
                    extension: self.id().to_owned(),
                    reason: error.to_string(),
                }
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
        on_panic: OnPanic,
    ) -> Result<(EngineConfig, Connection), ExtError> {
        let program = self.source.load(&self.manifest)?;
        let channel = HostChannel::new();
        let params = self.params(kind, id, params);
        let (app, context) = program.launch(&self.manifest, params.clone(), on_panic);
        let mut config = EngineConfig::new(app);
        config.ui_sets = crate::ui_sets();
        config.host = channel.clone();
        config.context = context;
        config.data_dir = Some(self.data.storage_dir());
        config.storage = Some(self.data.clone());
        #[cfg(feature = "tsx")]
        {
            config.network = Some(nsh_engine::net::network());
        }
        let connection = self.connect(Arc::new(channel), params);
        Ok((config, connection))
    }

    pub(crate) fn has_background(&self) -> bool {
        lock(&self.background).is_some()
    }

    pub(crate) fn stop_background(&self) {
        if let Some(background) = lock(&self.background).take() {
            stop(background);
        }
    }

    /// Stops the background instance when it got no event for `idle`.
    pub(crate) fn trim_background(&self, idle: Duration) {
        let mut slot = lock(&self.background);
        if let Some(background) = slot.take_if(|b| b.used.elapsed() >= idle) {
            stop(background);
        }
    }

    pub(crate) fn failed(&self, message: &str) {
        log::warn!("extension {}: {message}", self.id());
        *lock(&self.last_error) = Some(message.to_owned());
        self.shared.activity.publish(());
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
    // What goes wrong from now on concerns nobody.
    let _ = background.failed.set(Instant::now());
    let stopped = std::thread::Builder::new()
        .name("ext-stop".to_owned())
        .spawn(move || drop(background.engine));
    if let Err(error) = stopped {
        log::error!("cannot stop an extension's engine on a thread: {error}");
    }
}

/// Hears what goes wrong in one background instance, on its engine's thread.
struct Watch {
    extension: Weak<Extension>,
    failed: Arc<OnceLock<Instant>>,
    errors: RateLimit,
    /// The last error that was reported, and when.
    last: Mutex<Option<(String, Instant)>>,
}

impl Watch {
    /// The instance cannot go on: it is stopped, and started again for a later event.
    fn fatal(&self, message: &str) {
        let Some(extension) = self.extension.upgrade() else {
            return;
        };
        let now = Instant::now();
        if self.failed.set(now).is_ok() {
            *lock(&extension.failed_at) = Some(now);
            extension.drop_query();
            extension.failed(message);
        }
        // Elsewhere: this thread must not wait for whoever holds the lock. Without room in the
        // queue the next event does it.
        let _ = extension.shared.runtime.run({
            let extension = self.extension.clone();
            move || {
                if let Some(extension) = extension.upgrade() {
                    extension.reap();
                }
            }
        });
    }

    /// An exception nothing caught; the instance goes on, unless there are too many.
    fn uncaught(&self, message: &str) {
        let now = Instant::now();
        if self.failed.get().is_some() {
            return;
        }
        if !self.errors.take(now) {
            return self.fatal(&format!(
                "stopped after too many errors; the last: {message}"
            ));
        }
        let Some(extension) = self.extension.upgrade() else {
            return;
        };
        let mut last = lock(&self.last);
        let repeated = last
            .as_ref()
            .is_some_and(|(text, at)| text == message && now.duration_since(*at) < WINDOW);
        if !repeated && extension.failures.take(now) {
            *last = Some((message.to_owned(), now));
            extension.failed(message);
        }
    }
}

/// Shows nothing and listens for errors.
struct BackgroundSink(Arc<Watch>);

impl MountSink for BackgroundSink {
    fn submit(&self, _: nsh_core::MountBatch) {}

    fn report(&self, error: &AppError) {
        if error.is_fatal() {
            self.0.fatal(&error.message);
        } else {
            self.0.uncaught(&error.message);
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
