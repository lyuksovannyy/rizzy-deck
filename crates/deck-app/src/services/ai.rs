//! Language models: the providers, the installed command line tools, the conversations, and the
//! prompt that waits for the AI page.

use super::diagnostics::Diagnostics;
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Lifecycle, Request, STOP_LIMIT};
use deck_ai::{
    AiError, AiSettings, Canceller, ChatHandle, ChatRequest, ConversationStore, HarnessKind,
    Install, Registry,
};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::paths::Paths;
use deck_core::settings::{Section as _, SettingsStore};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Why there is no answer.
#[derive(Debug, thiserror::Error)]
pub enum AiServiceError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The provider refused.
    #[error(transparent)]
    Ai(#[from] AiError),
}

/// What changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiNews {
    /// The providers, or whether they are ready: the settings changed or a search for tools ended.
    Providers,
    /// A prompt waits: [`Ai::take_pending`].
    Pending,
}

/// A prompt on its way to the AI page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The text.
    pub text: String,
    /// Whether to send it at once, or to leave it in the field.
    pub submit: bool,
}

struct Inner {
    slot: Slot<Arc<Registry>>,
    store: ConversationStore,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    harnesses: Mutex<Vec<(HarnessKind, Install)>>,
    /// The chats that may still run, to end their child processes when the application quits.
    chats: Mutex<Vec<Canceller>>,
    pending: Mutex<Option<Prompt>>,
    news: Bus<AiNews>,
    requests: Sender<Request>,
}

/// The AI service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Ai(Arc<Inner>);

impl Ai {
    pub(super) fn new(
        paths: &Paths,
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        requests: Sender<Request>,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Ai, states.clone()),
            store: ConversationStore::new(paths),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            harnesses: Mutex::default(),
            chats: Mutex::default(),
            pending: Mutex::default(),
            news: Bus::new(),
            requests,
        }))
    }

    pub(super) fn start(&self, registry: Registry, lifecycle: &Lifecycle) {
        self.0.slot.starting();
        let changes = self.0.settings.subscribe();
        let registry = Arc::new(registry);
        // What was set before the subscription.
        registry.configure(self.0.settings.get());
        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let follower = registry.clone();
        let worker = std::thread::Builder::new()
            .name("ai settings".into())
            .spawn(move || {
                loop {
                    let change = flume::Selector::new()
                        .recv(&ended, |_| None)
                        .recv(&changes, Result::ok)
                        .wait();
                    match change {
                        Some(change) if change.section == AiSettings::NAME => {
                            follower.configure(this.0.settings.get());
                            this.0.news.publish(AiNews::Providers);
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            });
        if let Err(error) = &worker {
            let error = ServiceError::unavailable(ServiceId::Ai, error);
            self.0.diagnostics.report_failure(&error);
            self.0.slot.failed(error);
            return;
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Ai, STOP_LIMIT, move || {
            this.0.slot.stop();
            drop(quit);
            let chats = std::mem::take(&mut *lock(&this.0.chats));
            chats.iter().for_each(Canceller::cancel);
            let until = Instant::now() + STOP_LIMIT;
            for chat in chats {
                if !chat.wait_stopped(until.saturating_duration_since(Instant::now())) {
                    log::warn!("an answer of a model did not end in time");
                }
            }
        });
        if self.0.slot.ready(registry) {
            self.find_harnesses();
        }
    }

    /// The providers. Ask them with [`Self::chat`], which ends the answer when the application
    /// quits; everything else may be used directly.
    pub fn registry(&self) -> Result<Arc<Registry>, ServiceError> {
        self.0.slot.get()
    }

    /// Asks a provider, or the default one. Keep the handle for as long as the answer matters.
    pub fn chat(
        &self,
        provider: Option<&str>,
        request: ChatRequest,
    ) -> Result<ChatHandle, AiServiceError> {
        let registry = self.registry()?;
        // Locked until the chat is in the list, so that a stop meanwhile finds it.
        let mut chats = lock(&self.0.chats);
        self.0.slot.get()?;
        let chat = registry.chat(provider, request)?;
        chats.retain(|chat| !chat.wait_stopped(Duration::ZERO));
        chats.push(chat.canceller());
        Ok(chat)
    }

    /// The conversations on disk. Works even when the service does not run. Every call reads or
    /// writes files.
    pub fn conversations(&self) -> &ConversationStore {
        &self.0.store
    }

    /// The command line tools that were found, such as claude or codex.
    pub fn harnesses(&self) -> Vec<(HarnessKind, Install)> {
        lock(&self.0.harnesses).clone()
    }

    /// Looks for command line tools again, in the background. [`AiNews::Providers`] follows.
    pub fn find_harnesses(&self) {
        let Ok(registry) = self.0.slot.get() else {
            return;
        };
        let this = self.clone();
        let spawned = super::spawn("ai harnesses", move || {
            registry.detector().refresh();
            let found = registry.detector().detect_all();
            log::info!(
                "AI tools installed: {:?}",
                found.iter().map(|(kind, _)| kind.id()).collect::<Vec<_>>()
            );
            *lock(&this.0.harnesses) = found;
            this.0.news.publish(AiNews::Providers);
        });
        if let Err(error) = spawned {
            log::error!("AI tools could not be looked for: {error}");
        }
    }

    /// Opens the AI page with a prompt. The page takes it with [`Self::take_pending`], when it is
    /// made and on [`AiNews::Pending`].
    pub fn ask(&self, prompt: Prompt) {
        *lock(&self.0.pending) = Some(prompt);
        self.0.news.publish(AiNews::Pending);
        // Fails while quitting.
        let _ = self.0.requests.send(Request::OpenPage("ai".into()));
    }

    /// The prompt that waits, once.
    pub fn take_pending(&self) -> Option<Prompt> {
        lock(&self.0.pending).take()
    }

    /// What changes.
    pub fn subscribe(&self) -> Receiver<AiNews> {
        self.0.news.subscribe()
    }
}
