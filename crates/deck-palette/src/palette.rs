//! The engine.

use crate::apps::{self, AppCatalog};
use crate::browsers::{self, BrowserCatalog, BrowserId};
use crate::item::{Action, FixedText, Item, Section, View};
use crate::open::{OpenError, Opener, SystemOpener};
use crate::provider::{Cancelled, Deliver, Provider, Sink, StreamProvider, StreamSink, Worker};
use crate::providers::{
    AiProvider, ApplicationsProvider, Calculator, CalculatorProvider, CommandsProvider, Fetch,
    QuickLinksProvider, SettingsProvider, ShortcutOf, SuggestionsProvider, WebProvider, web,
};
use crate::query::{Config, Generations, Query};
use crate::ranking::{Start, rank};
use crate::settings::{self, PaletteSettings};
use crate::usage::UsageStore;
use deck_core::bus::{LossySender, lossy_channel};
use deck_core::command::{CommandError, CommandRegistry};
use deck_core::flume::Receiver;
use deck_core::paths::Paths;
use deck_core::settings::{
    Section as _, SettingDescriptor, SettingsChange, SettingsError, SettingsStore,
};
use parking_lot::{Mutex, RwLock};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// Installed programs and browsers are looked up again when the palette is used and the last look
/// is older than this.
const RESCAN_AFTER: Duration = Duration::from_secs(60);
/// How many updates wait for a slow reader. Each one is complete, so the oldest can go.
const UPDATE_CAPACITY: usize = 16;

/// What the palette works with. [`PaletteDeps::system`] fills it for the running system; tests
/// replace what touches it.
pub struct PaletteDeps {
    /// The settings, of which the palette registers its [section](PaletteSettings).
    pub settings: SettingsStore,
    /// The commands to show and invoke.
    pub commands: CommandRegistry,
    /// Tells changed shortcuts. Without it the commands' default shortcuts are shown.
    pub shortcut_of: Option<ShortcutOf>,
    /// Evaluates calculations. Without it there is no calculator.
    pub calculator: Option<Arc<dyn Calculator>>,
    /// Fetches search suggestions. Without it there are none.
    pub fetch: Option<Arc<dyn Fetch>>,
    /// Opens addresses, files and programs.
    pub opener: Arc<dyn Opener>,
    /// The installed programs.
    pub apps: AppCatalog,
    /// The installed browsers.
    pub browsers: BrowserCatalog,
    /// Where usage is remembered; `None` for the time of the process.
    pub usage_file: Option<PathBuf>,
    /// What to offer before anything is typed.
    pub start: Start,
    /// Settings of the settings page that are not in the store.
    pub more_settings: Vec<SettingDescriptor>,
}

impl PaletteDeps {
    /// Everything of the running system, without a calculator.
    pub fn system(settings: SettingsStore, commands: CommandRegistry, paths: &Paths) -> Self {
        #[cfg(feature = "http")]
        let fetch: Option<Arc<dyn Fetch>> = Some(Arc::new(crate::providers::HttpFetch::new()));
        #[cfg(not(feature = "http"))]
        let fetch = None;
        Self {
            settings,
            commands,
            shortcut_of: None,
            calculator: None,
            fetch,
            opener: Arc::new(SystemOpener::new()),
            apps: apps::system_catalog(paths),
            browsers: browsers::system_catalog(paths),
            usage_file: Some(paths.data_dir.join("palette/usage.json")),
            start: Start::default(),
            more_settings: Vec::new(),
        }
    }

    /// Sets the calculator.
    #[must_use]
    pub fn with_calculator(mut self, calculator: Arc<dyn Calculator>) -> Self {
        self.calculator = Some(calculator);
        self
    }

    /// Sets where the shown shortcuts come from.
    #[must_use]
    pub fn with_shortcuts(mut self, shortcut_of: ShortcutOf) -> Self {
        self.shortcut_of = Some(shortcut_of);
        self
    }
}

/// The rows for a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Results {
    /// The number of the query they answer. An [`Results`] from the channel whose number is not
    /// that of the last [`Palette::query`] is outdated and can be ignored.
    pub generation: u64,
    /// All rows, best first. Rows of a section are next to each other.
    pub items: Vec<Item>,
    /// Whether slow providers are still at work, so that more results may follow.
    pub pending: bool,
}

impl Results {
    /// The sections in order, with the rows of each.
    pub fn sections(&self) -> impl Iterator<Item = (&Section, &[Item])> {
        self.items
            .chunk_by(|a, b| a.section == b.section)
            .filter_map(|rows| Some((&rows.first()?.section, rows)))
    }
}

/// What the UI has to do after an action.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum Performed {
    /// Nothing more; close the palette.
    Done,
    /// A setting changed. Keep the palette open and show [`Palette::refresh`].
    Changed,
    /// Put this on the clipboard and close the palette.
    CopyText(String),
    /// Close the palette, paste this into the window that has the keyboard then, and switch the
    /// keyboard layout if it names one.
    PasteText(FixedText),
    /// Put this on the clipboard, close the palette, and switch the keyboard layout.
    CopyAndSwitch(FixedText),
    /// Replace the text of the input, with the cursor at the end.
    SetQuery(String),
    /// Go to this screen.
    PushView(View),
}

/// Why an action failed.
#[derive(Debug, thiserror::Error)]
pub enum PerformError {
    /// The command failed.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Something could not be opened.
    #[error(transparent)]
    Open(#[from] OpenError),
    /// The setting could not be changed.
    #[error(transparent)]
    Setting(#[from] SettingsError),
}

/// The command palette. See the [crate documentation](crate).
///
/// Clones share it. Its threads end when the last one is dropped.
#[derive(Clone)]
pub struct Palette {
    shared: Arc<Shared>,
    updates: Receiver<Results>,
}

struct Shared {
    settings: SettingsStore,
    commands: CommandRegistry,
    opener: Arc<dyn Opener>,
    apps: AppCatalog,
    browsers: BrowserCatalog,
    usage: UsageStore,
    start: Start,
    providers: RwLock<Vec<Arc<dyn Provider>>>,
    workers: RwLock<Vec<Worker>>,
    config: Mutex<(Arc<Config>, Receiver<SettingsChange>)>,
    generations: Generations,
    current: Mutex<Current>,
    /// Held from asking the providers again until the answer is stored and sent. Otherwise, of two changes at
    /// the same time, the answer from before the second one could come last and stay.
    refreshing: Mutex<()>,
    sender: LossySender<Results>,
}

/// The query on display.
#[derive(Default)]
struct Current {
    query: Option<Arc<Query>>,
    /// The rows of the instant providers, not ranked.
    instant: Vec<Item>,
    /// Those of the slow ones, with the index of the worker.
    streamed: Vec<(usize, Vec<Item>)>,
    /// How many slow providers are at work.
    pending: usize,
}

impl Palette {
    /// A palette with the built-in providers. It starts looking for programs and browsers in the
    /// background.
    pub fn new(deps: PaletteDeps) -> Self {
        let (sender, updates) = lossy_channel(UPDATE_CAPACITY);
        // Subscribed first, so that no change is lost in between.
        let changes = deps.settings.subscribe();
        let config = Arc::new(Config::new(deps.settings.get()));

        // Rows with equal scores stay in this order.
        let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
        if let Some(calculator) = deps.calculator {
            providers.push(Arc::new(CalculatorProvider::new(calculator)));
        }
        providers.push(Arc::new(CommandsProvider::new(
            deps.commands.clone(),
            deps.shortcut_of,
        )));
        providers.push(Arc::new(ApplicationsProvider::new(deps.apps.clone())));
        providers.push(Arc::new(QuickLinksProvider::new(deps.browsers.clone())));
        let settings = SettingsProvider::new(deps.settings.clone());
        providers.push(Arc::new(settings.with_more(deps.more_settings)));
        providers.push(Arc::new(WebProvider::new(deps.browsers.clone())));
        providers.push(Arc::new(AiProvider));

        let shared = Arc::new(Shared {
            settings: deps.settings,
            commands: deps.commands,
            opener: deps.opener,
            apps: deps.apps,
            browsers: deps.browsers,
            usage: UsageStore::open(deps.usage_file),
            start: deps.start,
            providers: RwLock::new(providers),
            workers: RwLock::default(),
            config: Mutex::new((config, changes)),
            generations: Generations::default(),
            current: Mutex::default(),
            refreshing: Mutex::default(),
            sender,
        });
        shared.register_settings();
        let weak = Arc::downgrade(&shared);
        shared.apps.on_change(move || {
            if let Some(shared) = weak.upgrade() {
                shared.show_again();
            }
        });
        let weak = Arc::downgrade(&shared);
        shared.browsers.on_change(move || {
            if let Some(shared) = weak.upgrade() {
                shared.register_settings();
                shared.show_again();
            }
        });
        let palette = Self { shared, updates };
        if let Some(fetch) = deps.fetch {
            palette.add_stream_provider(Arc::new(SuggestionsProvider::new(fetch)));
        }
        palette.shared.rescan();
        palette
    }

    /// Adds a provider that answers at once, after those there are.
    pub fn add_provider(&self, provider: Arc<dyn Provider>) {
        self.shared.providers.write().push(provider);
    }

    /// Adds a slow provider and starts its threads.
    pub fn add_stream_provider(&self, provider: Arc<dyn StreamProvider>) {
        self.shared.workers.write().push(Worker::start(provider));
    }

    /// The providers, as (id, title), the slow ones last.
    pub fn providers(&self) -> Vec<(String, String)> {
        let providers = self.shared.providers.read();
        let workers = self.shared.workers.read();
        let instant = providers.iter().map(|p| (p.id(), p.title()));
        let slow = workers
            .iter()
            .map(|w| (w.provider.id(), w.provider.title()));
        instant
            .chain(slow)
            .map(|(id, title)| (id.to_owned(), title.to_owned()))
            .collect()
    }

    /// Answers a new input. Call it on every change of the text, and with "" when the palette opens.
    ///
    /// Returns at once with the rows that are known; [`Self::updates`] delivers the list again
    /// whenever slow providers add to it. Work for earlier inputs is cancelled.
    pub fn query(&self, input: &str) -> Results {
        self.shared.query(input)
    }

    /// The complete results of the last query again, each time more rows arrive. Also sent, with
    /// the same number, when newly found programs change the list.
    ///
    /// It is one channel: with several receivers, each result reaches only one of them.
    pub fn updates(&self) -> Receiver<Results> {
        self.updates.clone()
    }

    /// Asks the instant providers again for the current input, after a change that they show, such
    /// as a flipped setting. The number of the query stays the same. `None` before the first query.
    pub fn refresh(&self) -> Option<Results> {
        let _refreshing = self.shared.refreshing.lock();
        self.shared.refresh()
    }

    /// What to call after a change that came from elsewhere, such as an answer from the network that
    /// a row shows: [`Self::refresh`], with the results going to [`Self::updates`]. It does not keep
    /// the palette alive. Not for the UI's thread.
    pub fn show_again(&self) -> impl Fn() + Clone + Send + Sync + 'static {
        let shared = Arc::downgrade(&self.shared);
        move || {
            if let Some(shared) = shared.upgrade() {
                shared.show_again();
            }
        }
    }

    /// Stops all work, when the palette closes. The next [`Self::query`] starts again.
    pub fn cancel(&self) {
        self.shared.generations.0.fetch_add(1, Ordering::AcqRel);
        *self.shared.current.lock() = Current::default();
    }

    /// Carries out an action that the user chose on a row, and remembers that the row was used.
    ///
    /// Commands run on this thread, and opening something may wait for the system for up to about a
    /// second, so a UI may want to call it from a background thread.
    pub fn choose(&self, item: &Item, action: &Action) -> Result<Performed, PerformError> {
        let performed = self.perform(action)?;
        // Copying the path of a program says that it matters, too. Typing a keyword is only half
        // way: the search that follows counts, for its engine or link.
        if !matches!(performed, Performed::SetQuery(_)) {
            self.record_use(item);
        }
        Ok(performed)
    }

    /// Carries out an action. See [`Self::choose`].
    pub fn perform(&self, action: &Action) -> Result<Performed, PerformError> {
        let shared = &self.shared;
        Ok(match action {
            Action::Invoke(invocation) => {
                shared.commands.invoke(invocation)?;
                Performed::Done
            }
            Action::OpenUrl {
                url,
                browser,
                private,
            } => {
                shared.open_url(url, browser.as_ref(), *private)?;
                Performed::Done
            }
            Action::OpenPath(path) => {
                shared.opener.open_path(path)?;
                Performed::Done
            }
            Action::RevealPath(path) => {
                shared.opener.reveal_path(path)?;
                Performed::Done
            }
            Action::LaunchApp { app, action } => {
                let apps = shared.apps.get();
                apps::launch(&apps, app, action.as_deref(), &*shared.opener)?;
                Performed::Done
            }
            Action::SetSetting { id, value } => {
                shared.settings.set_value(id, value.clone())?;
                Performed::Changed
            }
            Action::CopyText(text) => Performed::CopyText(text.clone()),
            Action::PasteText(fixed) => Performed::PasteText(fixed.clone()),
            Action::CopyAndSwitch(fixed) => Performed::CopyAndSwitch(fixed.clone()),
            Action::SetQuery(text) => Performed::SetQuery(text.clone()),
            Action::PushView(view) => Performed::PushView(view.clone()),
        })
    }

    /// Counts a use of a row, which raises it, or the row it [counts for](Item::usage_id), in later
    /// results. Other rows made of the query are not remembered. [`Self::choose`] does this by
    /// itself.
    pub fn record_use(&self, item: &Item) {
        let own = item.tracked.then_some(&item.id);
        if let Some(id) = item.usage_id.as_ref().or(own) {
            self.shared.usage.record(id);
        }
    }

    /// Forgets that a row was ever used; returns whether it was.
    pub fn forget_use(&self, item_id: &str) -> bool {
        self.shared.usage.forget(item_id)
    }

    /// The settings in effect, with the search engines.
    pub fn config(&self) -> Arc<Config> {
        self.shared.config()
    }

    /// The installed programs.
    pub fn apps(&self) -> &AppCatalog {
        &self.shared.apps
    }

    /// The installed browsers.
    pub fn browsers(&self) -> &BrowserCatalog {
        &self.shared.browsers
    }
}

impl Shared {
    fn config(&self) -> Arc<Config> {
        let mut config = self.config.lock();
        // Whoever falls behind misses changes, so any message means to read the section again.
        let lagged = config.1.len() >= SettingsStore::CHANGE_CAPACITY;
        let changed = config
            .1
            .drain()
            .filter(|change| change.section == PaletteSettings::NAME)
            .count();
        if changed == 0 && !lagged {
            return config.0.clone();
        }
        let new = Arc::new(Config::new(self.settings.get()));
        let engines_changed = new.engines != config.0.engines;
        config.0 = new.clone();
        // Under the lock, so that an older list is never registered last, and so that whoever gets
        // this configuration can count on its engines being valid settings.
        if engines_changed {
            settings::register(&self.settings, &new.engines, &self.browsers.get());
        }
        new
    }

    /// Offers the browsers there are now in the settings.
    fn register_settings(&self) {
        self.config();
        let config = self.config.lock();
        settings::register(&self.settings, &config.0.engines, &self.browsers.get());
    }

    fn rescan(&self) {
        self.apps.refresh_if_older(RESCAN_AFTER);
        self.browsers.refresh_if_older(RESCAN_AFTER);
    }

    fn query(self: &Arc<Self>, input: &str) -> Results {
        self.rescan();
        let generation = self.generations.0.fetch_add(1, Ordering::AcqRel) + 1;
        let query = Arc::new(Query::with_generation(
            input,
            self.config(),
            generation,
            self.generations.clone(),
        ));
        let instant = self.ask(&query);
        let workers = self.workers.read();
        let slow: Vec<_> = workers
            .iter()
            .enumerate()
            .filter(|(_, worker)| {
                let settings = &query.config().settings;
                settings.is_enabled(worker.provider.id()) && worker.provider.accepts(&query)
            })
            .collect();
        let results = {
            let mut current = self.current.lock();
            let new = Current {
                query: Some(query.clone()),
                instant,
                streamed: Vec::new(),
                pending: slow.len(),
            };
            if query.is_cancelled() {
                // Another thread was faster with a newer query, which stays.
                return self.results(&query, &new);
            }
            *current = new;
            self.results(&query, &current)
        };
        // Only now, as they may deliver at once.
        for (index, worker) in slow {
            let target: Weak<Self> = Arc::downgrade(self);
            worker.submit(query.clone(), StreamSink::new(target, index, generation));
        }
        results
    }

    /// The rows of the instant providers.
    fn ask(&self, query: &Query) -> Vec<Item> {
        // Cloned, so that a provider may use the palette.
        let providers = self.providers.read().clone();
        let mut sink = Sink::new();
        for provider in &providers {
            if query.config().settings.is_enabled(provider.id()) && provider.accepts(query) {
                provider.query(query, &mut sink);
            }
        }
        sink.into_items()
    }

    fn results(&self, query: &Query, current: &Current) -> Results {
        let streamed = current.streamed.iter().flat_map(|(_, items)| items);
        Results {
            generation: query.generation(),
            items: rank(
                current.instant.iter().chain(streamed).cloned(),
                &self.usage.boosts(),
                query.config().settings.max_results.clamp(1, 1000),
                (query.text().is_empty() && *query.route() == crate::query::Route::Root)
                    .then_some(&self.start),
            ),
            pending: current.pending > 0,
        }
    }

    /// Only with `refreshing` locked.
    fn refresh(&self) -> Option<Results> {
        let old = self.current.lock().query.clone()?;
        let query = Arc::new(Query::with_generation(
            old.input(),
            self.config(),
            old.generation(),
            self.generations.clone(),
        ));
        let instant = self.ask(&query);
        let mut current = self.current.lock();
        if query.is_cancelled() {
            return None;
        }
        current.query = Some(query.clone());
        current.instant = instant;
        Some(self.results(&query, &current))
    }

    /// Sends the current results again, from a thread that is not the UI's.
    fn show_again(&self) {
        let _refreshing = self.refreshing.lock();
        if let Some(results) = self.refresh() {
            // No receiver, no palette on screen.
            let _ = self.sender.send(results);
        }
    }

    fn open_url(
        &self,
        url: &str,
        browser: Option<&BrowserId>,
        private: bool,
    ) -> Result<(), OpenError> {
        let is_web = ["http://", "https://"].iter().any(|scheme| {
            url.get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        });
        let config = self.config();
        let chosen = &config.settings.default_browser;
        if !is_web || (browser.is_none() && !private && chosen.is_empty()) {
            return self.opener.open_url(url);
        }
        let find = || {
            let browsers = self.browsers.get();
            let found = match browser {
                Some(id) => browsers.iter().find(|browser| browser.id == *id),
                None => web::preferred(&config, &browsers),
            };
            found.cloned()
        };
        // On the very first run the catalog may still be empty.
        let found = find().or_else(|| {
            self.browsers.refresh();
            find()
        });
        match (found, browser) {
            (Some(browser), _) => self.opener.run(&browser.command(url, private)?),
            (None, Some(id)) => Err(OpenError::UnknownBrowser(id.clone())),
            (None, None) if private => Err(OpenError::NoDefaultBrowser),
            (None, None) => {
                log::warn!("the browser {chosen} is not installed; using the system's default");
                self.opener.open_url(url)
            }
        }
    }
}

impl Deliver for Shared {
    fn deliver(&self, provider: usize, generation: u64, items: Vec<Item>) -> Result<(), Cancelled> {
        let mut current = self.current.lock();
        let query = current.query.clone().ok_or(Cancelled)?;
        if query.generation() != generation || query.is_cancelled() {
            return Err(Cancelled);
        }
        if items.is_empty() {
            return Ok(());
        }
        match current.streamed.iter_mut().find(|(p, _)| *p == provider) {
            Some((_, known)) => known.extend(items),
            None => current.streamed.push((provider, items)),
        }
        // By provider rather than by who was faster.
        current.streamed.sort_by_key(|(provider, _)| *provider);
        // Sent under the lock, so that the last result in the channel is the most complete.
        let _ = self.sender.send(self.results(&query, &current));
        Ok(())
    }

    fn finished(&self, generation: u64) {
        let mut current = self.current.lock();
        let Some(query) = current.query.clone() else {
            return;
        };
        if query.generation() != generation || query.is_cancelled() {
            return;
        }
        current.pending = current.pending.saturating_sub(1);
        if current.pending == 0 {
            let _ = self.sender.send(self.results(&query, &current));
        }
    }
}
