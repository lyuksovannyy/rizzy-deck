//! What the AI page and the palette share: the conversations, which one is open, and who can
//! answer. It belongs to the application, so it outlives the windows.

use super::failure::Failure;
use super::history::{self, Done, Job};
use super::session::{Session, SessionEvent};
use crate::bridge;
use crate::services::{AiNews, Prompt, ServiceId, Services};
use deck_ai::{
    AiError, AiSettings, BackendConfig, ConversationId, ConversationSummary, HarnessKind,
    KeySource, ModelInfo, ProviderConfig, Readiness,
};
use deck_core::flume::{self, Receiver, Sender};
use deck_core::settings::Section as _;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Task};
use std::collections::HashMap;
use std::time::Duration;

/// How long quitting waits for the files.
const FLUSH_LIMIT: Duration = Duration::from_secs(3);

/// Whether a provider can answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It can, as far as that is known without asking. The text says where the key comes from, the
    /// address, or the version.
    Ready(SharedString),
    /// Something is missing.
    Missing {
        /// What, in a few words.
        brief: SharedString,
        /// What, and what helps.
        failure: Failure,
        /// It is the key, which this variable of the environment could have, too. Empty if none is
        /// known.
        key: Option<SharedString>,
    },
    /// The user turned it off.
    Off,
}

/// A provider of the settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderInfo {
    /// How it is set up.
    pub config: ProviderConfig,
    /// Whether it can answer.
    pub state: State,
    /// Whether the user stored a key for it, as opposed to one in the environment.
    pub has_key: bool,
}

impl ProviderInfo {
    /// Its id.
    pub fn id(&self) -> &str {
        &self.config.id
    }

    /// Its name.
    pub fn title(&self) -> SharedString {
        self.config.title().to_owned().into()
    }

    /// The Lucide name of its icon: what kind of backend it is.
    pub fn icon(&self) -> &'static str {
        match &self.config.backend {
            BackendConfig::Anthropic(_) => "cloud",
            BackendConfig::OpenAi(own) if is_local(&own.base_url) => "server",
            BackendConfig::OpenAi(_) => "cloud",
            BackendConfig::Harness(_) | BackendConfig::Command(_) => "square-terminal",
            BackendConfig::Unreadable(_) => "circle-alert",
        }
    }

    /// Whether it can be asked.
    pub fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }

    /// One line about its state.
    pub fn status(&self) -> SharedString {
        match &self.state {
            State::Ready(detail) => detail.clone(),
            State::Missing { brief, .. } => brief.clone(),
            State::Off => "Turned off".into(),
        }
    }
}

/// Whether an address is on this computer.
fn is_local(address: &str) -> bool {
    let host = address.split("://").nth(1).unwrap_or(address);
    ["localhost", "127.", "[::1]", "0.0.0.0"]
        .iter()
        .any(|local| host.starts_with(local))
}

/// The models of a provider.
#[derive(Debug, Clone, PartialEq)]
pub enum Models {
    /// It is being asked.
    Loading,
    /// It has these. None if it cannot list them.
    Ready(Vec<ModelInfo>),
    /// It did not say.
    Failed(SharedString),
}

/// Which part of the page is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The conversations.
    Chat,
    /// The providers, with one of them open.
    Providers(Option<String>),
}

/// What a command asks of the page. Commands run on other threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    /// A new conversation.
    New,
    /// The cursor in the field for a question.
    Focus,
    /// The providers.
    Providers,
}

/// See the module.
pub struct Hub {
    services: Services,
    files: Sender<Job>,
    /// What the thread for the files needs, until it is started.
    asleep: Option<(Receiver<Job>, Sender<Done>)>,
    sessions: HashMap<ConversationId, Entity<Session>>,
    current: Entity<Session>,
    list: Vec<ConversationSummary>,
    listed: bool,
    list_error: Option<SharedString>,
    providers: Vec<ProviderInfo>,
    default: Option<String>,
    models: HashMap<String, Models>,
    problem: Option<(SharedString, SharedString)>,
    place: Place,
    focus_wanted: bool,
    refresh: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
}

struct Shared(Entity<Hub>);

impl Global for Shared {}

/// Makes the hub. Once, before the services start.
pub fn install(cx: &mut App) -> Sender<Wish> {
    let services = Services::global(cx).clone();
    let (wishes, wished) = flume::unbounded();
    let hub = cx.new(|cx| Hub::new(services, wished, cx));
    cx.on_app_quit({
        let hub = hub.clone();
        move |cx| {
            hub.update(cx, |hub, cx| hub.close(cx));
            async {}
        }
    })
    .detach();
    cx.set_global(Shared(hub));
    wishes
}

/// The hub.
pub fn hub(cx: &App) -> Entity<Hub> {
    cx.global::<Shared>().0.clone()
}

impl Hub {
    fn new(services: Services, wishes: Receiver<Wish>, cx: &mut Context<Self>) -> Self {
        let mut tasks = Vec::new();
        tasks.push(bridge::deliver(
            wishes,
            cx,
            |this: &mut Self, wishes, cx| {
                for wish in wishes {
                    match wish {
                        Wish::New => {
                            this.new_chat(cx);
                        }
                        Wish::Focus => this.want_focus(cx),
                        Wish::Providers => this.go(Place::Providers(None), cx),
                    }
                }
            },
        ));
        let (files, work) = flume::unbounded();
        let (report, done) = flume::unbounded();
        tasks.push(bridge::deliver(done, cx, |this: &mut Self, batch, cx| {
            for done in batch {
                this.done(done, cx);
            }
        }));
        tasks.push(bridge::deliver(
            services.ai.subscribe(),
            cx,
            |this: &mut Self, news, cx| {
                if news.contains(&AiNews::Providers) {
                    this.refresh_providers(cx);
                }
                if news.contains(&AiNews::Pending) {
                    this.take_pending(cx);
                }
            },
        ));
        tasks.push(bridge::deliver(
            services.changes(),
            cx,
            |this: &mut Self, changes, cx| {
                if changes.contains(&ServiceId::Ai) {
                    this.refresh_providers(cx);
                }
            },
        ));
        // The service tells about its settings, but it may not run.
        tasks.push(bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, changes, cx| {
                if changes
                    .iter()
                    .any(|change| change.section == AiSettings::NAME)
                {
                    this.refresh_providers(cx);
                }
            },
        ));
        let current = Self::blank(&services, &files, cx);
        let mut this = Self {
            services,
            files,
            asleep: Some((work, report)),
            sessions: HashMap::new(),
            current,
            list: Vec::new(),
            listed: false,
            list_error: None,
            providers: Vec::new(),
            default: None,
            models: HashMap::new(),
            problem: None,
            place: Place::Chat,
            focus_wanted: false,
            refresh: None,
            _tasks: tasks,
        };
        this.refresh_providers(cx);
        this
    }

    fn blank(services: &Services, files: &Sender<Job>, cx: &mut Context<Self>) -> Entity<Session> {
        let session = cx.new(|_| Session::new(services.clone(), files.clone()));
        Self::watch(&session, cx);
        session
    }

    fn watch(session: &Entity<Session>, cx: &mut Context<Self>) {
        cx.subscribe(session, |this, session, event, cx| {
            // A conversation is in the list from its first question on.
            if matches!(event, SessionEvent::Details | SessionEvent::Rows { .. }) {
                let read = session.read(cx);
                if !read.turns().is_empty() && !read.is_loading() {
                    let id = read.id().clone();
                    this.sessions.entry(id).or_insert_with(|| session.clone());
                }
                cx.notify();
            }
        })
        .detach();
    }

    /// Starts to read and write the conversations. Not before somebody needs them: many a time the
    /// application runs without a question.
    pub fn wake(&mut self) {
        let Some((work, report)) = self.asleep.take() else {
            return;
        };
        // Cannot fail, for this has the other end.
        let _ = self.files.send(Job::List);
        let store = self.services.ai.conversations().clone();
        if let Err(error) = history::start(store, work, report) {
            self.services
                .notify
                .error("Conversations cannot be saved", error);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.asleep.is_some() {
            return;
        }
        for session in self.sessions.values() {
            session.update(cx, |session, _| session.close());
        }
        self.current.update(cx, |session, _| session.close());
        history::flush(&self.files, FLUSH_LIMIT);
    }

    /// The services.
    pub fn services(&self) -> &Services {
        &self.services
    }

    fn done(&mut self, done: Done, cx: &mut Context<Self>) {
        match done {
            Done::Listed(Ok(list)) => {
                self.listed = true;
                self.list_error = None;
                self.list = list;
            }
            Done::Listed(Err(error)) => {
                self.listed = true;
                self.list_error = Some(error.into());
            }
            Done::Loaded(id, result) => {
                if let Some(session) = self.sessions.get(&id) {
                    session.update(cx, |session, cx| session.loaded(result, cx));
                }
            }
            Done::Saved(summary) => {
                self.list.retain(|known| known.id != summary.id);
                let place = self
                    .list
                    .partition_point(|known| known.updated_ms > summary.updated_ms);
                self.list.insert(place, summary);
            }
            Done::NotSaved(error) => self
                .services
                .notify
                .error("The conversation was not saved", error),
            Done::NotDeleted(error) => {
                self.services
                    .notify
                    .error("The conversation was not deleted", error);
                let _ = self.files.send(Job::List);
            }
        }
        cx.notify();
    }

    // The conversations.

    /// The saved conversations, the latest first.
    pub fn list(&self) -> &[ConversationSummary] {
        &self.list
    }

    /// Whether the list was read.
    pub fn is_listed(&self) -> bool {
        self.listed
    }

    /// Why the list could not be read.
    pub fn list_error(&self) -> Option<SharedString> {
        self.list_error.clone()
    }

    /// The conversation that is open.
    pub fn current(&self) -> &Entity<Session> {
        &self.current
    }

    /// Whether an answer to this conversation is arriving.
    pub fn is_answering(&self, id: &ConversationId, cx: &App) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|session| session.read(cx).is_answering())
    }

    fn set_current(&mut self, session: Entity<Session>, cx: &mut Context<Self>) {
        self.current = session;
        self.place = Place::Chat;
        // What nobody needs to keep in memory is read again when it is opened.
        let current = self.current.clone();
        self.sessions.retain(|_, session| {
            let read = session.read(cx);
            *session == current || read.is_answering() || !read.draft().is_empty()
        });
        cx.notify();
    }

    /// Opens a conversation of the list.
    pub fn open(&mut self, id: &ConversationId, cx: &mut Context<Self>) {
        let session = match self.sessions.get(id) {
            Some(session) => session.clone(),
            None => {
                let (services, files) = (self.services.clone(), self.files.clone());
                let session = cx.new(|_| Session::loading(id.clone(), services, files));
                Self::watch(&session, cx);
                self.sessions.insert(id.clone(), session.clone());
                let _ = self.files.send(Job::Load(id.clone()));
                session
            }
        };
        self.set_current(session, cx);
    }

    /// Opens a conversation that is not in the list, such as one of the palette.
    pub fn show(&mut self, session: Entity<Session>, cx: &mut Context<Self>) {
        self.focus_wanted = true;
        self.set_current(session, cx);
    }

    /// Opens a new conversation, or stays if this one is new.
    pub fn new_chat(&mut self, cx: &mut Context<Self>) -> Entity<Session> {
        self.focus_wanted = true;
        if self.current.read(cx).is_blank() {
            self.place = Place::Chat;
            cx.notify();
        } else {
            let session = Self::blank(&self.services, &self.files, cx);
            self.set_current(session, cx);
        }
        self.current.clone()
    }

    /// A conversation for the palette. It is not the open one.
    pub fn aside(&mut self, cx: &mut Context<Self>) -> Entity<Session> {
        self.wake();
        Self::blank(&self.services, &self.files, cx)
    }

    /// Changes the title of a conversation.
    pub fn rename(&mut self, id: &ConversationId, title: &str, cx: &mut Context<Self>) {
        match self.sessions.get(id) {
            Some(session) => session.update(cx, |session, cx| session.rename(title, cx)),
            None => {
                let _ = self.files.send(Job::Rename(id.clone(), title.to_owned()));
            }
        }
        if let Some(known) = self.list.iter_mut().find(|known| known.id == *id)
            && !title.trim().is_empty()
        {
            title.trim().clone_into(&mut known.title);
        }
        cx.notify();
    }

    /// Deletes a conversation for good.
    pub fn delete(&mut self, id: &ConversationId, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.remove(id) {
            session.update(cx, |session, cx| session.delete(cx));
        }
        let _ = self.files.send(Job::Delete(id.clone()));
        self.list.retain(|known| known.id != *id);
        if self.current.read(cx).id() == id {
            let session = Self::blank(&self.services, &self.files, cx);
            self.set_current(session, cx);
        }
        cx.notify();
    }

    /// Takes the prompt that waits in the service, if there is one.
    pub fn take_pending(&mut self, cx: &mut Context<Self>) {
        if let Some(prompt) = self.services.ai.take_pending() {
            self.ask(prompt, cx);
        }
    }

    /// Asks in a new conversation, or leaves the text in its field. A prompt without a text only
    /// leads to the field.
    pub fn ask(&mut self, prompt: Prompt, cx: &mut Context<Self>) {
        self.wake();
        self.focus_wanted = true;
        if prompt.text.trim().is_empty() {
            self.place = Place::Chat;
            cx.notify();
            return;
        }
        let session = self.new_chat(cx);
        session.update(cx, |session, cx| {
            if prompt.submit {
                session.send(&prompt.text, cx);
            } else {
                session.set_draft(prompt.text, cx);
            }
        });
    }

    /// Whether the field for a question should get the keyboard, once.
    pub fn take_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus_wanted)
    }

    /// Asks the page to give the field for a question the keyboard.
    pub fn want_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_wanted = true;
        self.place = Place::Chat;
        cx.notify();
    }

    // The providers.

    /// Which part of the page is open.
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// Opens a part of the page.
    pub fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        self.place = place;
        cx.notify();
    }

    /// Every provider of the settings.
    pub fn providers(&self) -> &[ProviderInfo] {
        &self.providers
    }

    /// A provider by its id.
    pub fn provider(&self, id: &str) -> Option<&ProviderInfo> {
        self.providers.iter().find(|provider| provider.id() == id)
    }

    /// The id of the provider that answers unless another is chosen.
    pub fn default_provider(&self) -> Option<&str> {
        self.default.as_deref()
    }

    /// What is wrong with the service and what helps, if it does not run.
    pub fn problem(&self) -> Option<(SharedString, SharedString)> {
        self.problem.clone()
    }

    /// Finds out again who can answer. Reads files, so it does that on another thread.
    pub fn refresh_providers(&mut self, cx: &mut Context<Self>) {
        let services = self.services.clone();
        self.refresh = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { look(&services) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let changed = this
                    .providers
                    .iter()
                    .map(|known| &known.config)
                    .ne(found.providers.iter().map(|provider| &provider.config))
                    || this
                        .providers
                        .iter()
                        .map(|known| &known.state)
                        .ne(found.providers.iter().map(|provider| &provider.state));
                if changed {
                    // A failure may be over, and an address may be another one.
                    this.models.clear();
                }
                this.providers = found.providers;
                this.default = found.default;
                this.problem = found.problem;
                cx.notify();
            });
        }));
    }

    /// The models of a provider, as far as they are known.
    pub fn models(&self, provider: &str) -> Option<&Models> {
        self.models.get(provider)
    }

    /// Asks a provider for its models, unless that has happened.
    pub fn load_models(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.models.contains_key(id) {
            return;
        }
        let Ok(provider) = self
            .services
            .ai
            .registry()
            .map_err(|error| error.to_string())
            .and_then(|registry| registry.get(id).map_err(|error| error.to_string()))
        else {
            return;
        };
        let (result, wait) = flume::bounded(1);
        // On a thread of its own, because a server that is down blocks for a long time.
        let started = crate::services::spawn("ai models", move || {
            let _ = result.send(provider.models());
        });
        if let Err(error) = started {
            self.models
                .insert(id.to_owned(), Models::Failed(error.to_string().into()));
            return;
        }
        self.models.insert(id.to_owned(), Models::Loading);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let Ok(result) = wait.recv_async().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let models = match result {
                    Ok(models) => Models::Ready(models),
                    Err(error) => {
                        let name = this.provider(&id).map(ProviderInfo::title);
                        let name = name.unwrap_or_else(|| id.clone().into());
                        Models::Failed(Failure::of(&error, Some(&id), &name).title)
                    }
                };
                this.models.insert(id, models);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The model a conversation gets from this provider when it names none; empty if the provider
    /// decides.
    pub fn default_model(&self, id: &str) -> SharedString {
        let settings: AiSettings = self.services.settings.get();
        let chosen = settings.default_model.trim();
        if !chosen.is_empty() && self.default_provider() == Some(id) {
            return chosen.to_owned().into();
        }
        settings
            .provider(id)
            .map(|config| config.model.trim().to_owned())
            .unwrap_or_default()
            .into()
    }

    /// Changes the settings, and says so if that does not work.
    pub fn change_settings(&self, change: impl FnOnce(&mut AiSettings)) {
        if let Err(error) = self.services.settings.update(change) {
            self.services
                .notify
                .error("The AI settings were not changed", error);
        }
    }

    /// Changes one provider.
    pub fn change_provider(&self, id: &str, change: impl FnOnce(&mut ProviderConfig)) {
        self.change_settings(|settings| {
            if let Some(config) = settings.providers.iter_mut().find(|config| config.id == id) {
                change(config);
            }
        });
    }
}

struct Found {
    providers: Vec<ProviderInfo>,
    default: Option<String>,
    problem: Option<(SharedString, SharedString)>,
}

fn look(services: &Services) -> Found {
    let settings: AiSettings = services.settings.get();
    let registry = services.ai.registry();
    let versions: HashMap<HarnessKind, Option<String>> = services
        .ai
        .harnesses()
        .into_iter()
        .map(|(kind, install)| (kind, install.version))
        .collect();
    let problem = registry.as_ref().err().map(|error| {
        let known = services.diagnostics.of(ServiceId::Ai).into_iter().next();
        match known {
            Some(known) => (known.problem.into(), known.fix.unwrap_or_default().into()),
            None => (
                SharedString::from(error.to_string()),
                SharedString::default(),
            ),
        }
    });
    let registry = registry.ok();
    if let Some(registry) = &registry {
        // The service follows the settings on another thread, which may not have got to it.
        registry.configure(settings.clone());
    }
    let default = registry
        .as_ref()
        .and_then(|registry| registry.default_provider().ok())
        .map(|provider| provider.id().to_owned())
        .or_else(|| Some(settings.default_provider.trim().to_owned()).filter(|id| !id.is_empty()));
    let providers = settings
        .providers
        .into_iter()
        .map(|config| {
            let mut has_key = false;
            let state = if !config.enabled {
                State::Off
            } else {
                let name = config.title().to_owned();
                let missing = |error: &AiError| State::Missing {
                    brief: match error {
                        AiError::MissingKey { .. } => "Needs an API key".into(),
                        AiError::NotInstalled { .. } => "Not installed".into(),
                        _ => "Not set up".into(),
                    },
                    failure: Failure::of(error, Some(&config.id), &name),
                    key: match error {
                        AiError::MissingKey { env, .. } => Some(env.clone().into()),
                        _ => None,
                    },
                };
                match registry.as_ref().map(|registry| registry.get(&config.id)) {
                    None => State::Missing {
                        brief: "Not available".into(),
                        failure: Failure::new("AI is not available", "", Vec::new()),
                        key: None,
                    },
                    Some(Err(error)) => missing(&error),
                    Some(Ok(provider)) => match provider.readiness() {
                        Readiness::Key(KeySource::Environment(variable)) => {
                            State::Ready(format!("Key from {variable}").into())
                        }
                        Readiness::Key(KeySource::File) => {
                            has_key = true;
                            State::Ready("Key saved".into())
                        }
                        Readiness::Server(address) => State::Ready(address.into()),
                        Readiness::Installed(path) => {
                            let version = match &config.backend {
                                BackendConfig::Harness(own) if own.program.is_empty() => {
                                    versions.get(&own.harness).cloned().flatten()
                                }
                                _ => None,
                            };
                            State::Ready(match version {
                                Some(version) => short_version(&version).into(),
                                None => path.display().to_string().into(),
                            })
                        }
                        Readiness::NotReady(error) => missing(&error),
                    },
                }
            };
            // A provider that is not ready for another reason, or has a server without a need for
            // keys, may have one anyway.
            if !has_key && let Some(registry) = &registry {
                has_key = matches!(
                    registry.secrets().find(&config.id, ""),
                    Ok(Some((_, KeySource::File)))
                );
            }
            ProviderInfo {
                config,
                state,
                has_key,
            }
        })
        .collect();
    Found {
        providers,
        default,
        problem,
    }
}

/// "Version 2.1.9" from what a program says about itself, such as "2.1.9 (Claude Code)" or
/// "ollama version is 0.5.1".
fn short_version(text: &str) -> String {
    let number = text
        .split_whitespace()
        .map(|word| word.trim_start_matches('v').trim_end_matches([',', ';']))
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()) && word.contains('.'));
    match number {
        Some(number) => format!("Version {number}"),
        None => text.trim().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_short() {
        assert_eq!(short_version("2.1.9 (Claude Code)"), "Version 2.1.9");
        assert_eq!(short_version("ollama version is 0.5.1"), "Version 0.5.1");
        assert_eq!(short_version("v1.2.3"), "Version 1.2.3");
        assert_eq!(short_version("nightly"), "nightly");
    }

    #[test]
    fn local_servers_are_told_apart() {
        assert!(is_local("http://localhost:11434/v1"));
        assert!(is_local("127.0.0.1:80"));
        assert!(!is_local("https://openrouter.ai/api/v1"));
    }
}
