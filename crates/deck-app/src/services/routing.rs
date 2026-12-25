//! The deck's virtual audio devices, the routing of applications, and the microphone of the system.
//!
//! The devices follow the "routing" section of the settings ([`RoutingConfig`]): an output for
//! every mixer channel, "Rizzy Deck Stream", and the "Rizzy Deck Microphone" that other
//! applications pick as their input. [`super::Audio`] records the channels and plays the stream mix
//! into the microphone. What the microphone gets is linked to "Rizzy Deck Stream" as well, so that
//! streaming software can record that output.
//!
//! The devices are removed when the application quits. After a crash the next start removes them.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, sentence};
use super::{Factory, Lifecycle, STOP_LIMIT};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Selector};
use deck_core::paths::Paths;
use deck_core::platform::PlatformError;
use deck_core::settings::{Section as _, SettingsStore};
use deck_routing::{
    DeckDevice, DeviceRef, Direction, Graph, GraphEvent, MicControl, MicRules, Node, Router,
    RouterEvent, RouterOptions, RoutingBackend, RoutingConfig, RoutingError,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Why something about the devices or the microphone did not work.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RoutingServiceError {
    /// The service does not run.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The audio system refused.
    #[error(transparent)]
    Routing(#[from] RoutingError),
}

/// The routing service. Clones share it; any thread may use it, but everything that asks the
/// system blocks for up to a few seconds, so keep that off the main thread.
#[derive(Clone)]
pub struct Routing {
    slot: Slot<Arc<Router>>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
    events: Bus<RouterEvent>,
    graph_changes: Bus<()>,
}

impl Routing {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self {
            slot: Slot::new(ServiceId::Routing, states.clone()),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
            events: Bus::new(),
            // One message says it all, however many changes it stands for.
            graph_changes: Bus::with_capacity(1),
        }
    }

    pub(super) fn start(
        &self,
        open: &Factory<Arc<dyn RoutingBackend>>,
        paths: &Paths,
        lifecycle: &Lifecycle,
    ) {
        self.slot.starting();
        // Before the configuration is read, so that no change falls in between.
        let changes = self.settings.subscribe();
        let router = open().and_then(|backend| {
            Router::start(backend, self.settings.get(), RouterOptions::for_app(paths))
                .map_err(|error| ServiceError::unavailable(ServiceId::Routing, error))
        });
        let router = match router {
            Ok(router) => router,
            Err(error) => {
                self.diagnostics.report_failure(&error);
                self.slot.failed(error);
                return;
            }
        };
        let events = router.subscribe();
        let graph = router.backend().subscribe();
        // What failed before the subscription.
        self.report(&router);
        self.link_stream(&router);
        if !self.slot.ready(Arc::new(router)) {
            return;
        }
        // Whoever listened before the start has not seen this graph.
        self.graph_changes.publish(());

        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("routing".into())
            .spawn(move || this.run(&events, &graph, &changes, &ended));
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Routing, STOP_LIMIT, move || {
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the routing thread panicked");
            }
            if let Some(router) = this.slot.stop() {
                close(router);
            }
        });
    }

    fn run(
        &self,
        events: &Receiver<RouterEvent>,
        graph: &Receiver<GraphEvent>,
        changes: &Receiver<deck_core::settings::SettingsChange>,
        ended: &Receiver<()>,
    ) {
        enum Next {
            Event(RouterEvent),
            Graph,
            Settings(String),
            End,
        }
        loop {
            let next = Selector::new()
                .recv(ended, |_| Next::End)
                .recv(events, |event| event.map_or(Next::End, Next::Event))
                .recv(graph, |event| event.map_or(Next::End, |_| Next::Graph))
                .recv(changes, |change| {
                    change.map_or(Next::End, |change| Next::Settings(change.section))
                })
                .wait();
            match next {
                Next::Event(event) => {
                    match &event {
                        RouterEvent::DeviceCreated(DeckDevice::Stream, _)
                        | RouterEvent::DeviceCreated(DeckDevice::MicrophoneFeed, _) => {
                            if let Ok(router) = self.slot.get() {
                                self.link_stream(&router);
                            }
                        }
                        RouterEvent::Failed { action, error } => {
                            self.diagnostics.report(failure(action, error));
                        }
                        RouterEvent::Resolved { action } => {
                            let key = format!("failed:{action}");
                            self.diagnostics.clear(ServiceId::Routing, &key);
                        }
                        _ => {}
                    }
                    self.events.publish(event);
                }
                Next::Graph => {
                    for _ in graph.try_iter() {}
                    self.graph_changes.publish(());
                }
                Next::Settings(section) if section == RoutingConfig::NAME => {
                    if let Ok(router) = self.slot.get() {
                        // The router reports each failure anew for the new configuration.
                        (self.diagnostics).replace(ServiceId::Routing, "failed:", Vec::new());
                        router.set_config(self.settings.get());
                    }
                }
                Next::Settings(_) => {}
                Next::End => break,
            }
        }
    }

    fn report(&self, router: &Router) {
        let errors = router.reconcile();
        let known = router.failures();
        for (action, error) in &known {
            self.diagnostics.report(failure(action, error));
        }
        // What is not tried again has no name.
        for error in errors.iter().filter(|e| known.iter().all(|(_, k)| k != *e)) {
            let action = "set up the audio devices";
            self.diagnostics.report(failure(action, error));
        }
    }

    /// Lets the stream output carry what the microphone gets.
    fn link_stream(&self, router: &Router) {
        let backend = router.backend();
        if !backend.capabilities().port_links {
            return;
        }
        let devices = router.devices();
        let node = |device| devices.get(&device).map(|device| device.node);
        let (Some(feed), Some(stream)) =
            (node(DeckDevice::MicrophoneFeed), node(DeckDevice::Stream))
        else {
            return;
        };
        // The ports of a new device follow a moment after it.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match backend.link_nodes(feed, stream) {
                Ok(()) => return,
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                Err(error) => {
                    let action = "send the stream mix to the stream output";
                    self.diagnostics.report(failure(action, &error));
                    return;
                }
            }
        }
    }

    /// Whether the service runs, and if not, why.
    pub fn status(&self) -> Result<(), ServiceError> {
        self.slot.get().map(|_| ())
    }

    /// Uses the router: its devices, rules by hand, volumes of applications. Do not keep anything
    /// that borrows from it. Blocks as long as `read` does.
    pub fn with_router<T>(&self, read: impl FnOnce(&Router) -> T) -> Result<T, ServiceError> {
        Ok(read(&*self.slot.get()?))
    }

    /// Everything the audio system has: devices, applications that play or record, links. Cheap,
    /// as it was reported last, so the main thread may ask for it. [`Self::subscribe_graph`] says
    /// when to ask again.
    ///
    /// Acting on it is not cheap: moving a stream, or changing a volume or a mute, with
    /// [`Self::with_router`] waits for the audio system. Do that on a background thread.
    pub fn graph(&self) -> Result<Arc<Graph>, ServiceError> {
        self.with_router(|router| router.backend().graph())
    }

    /// A message after every change of [`Self::graph`]: an application started or stopped playing, a
    /// volume or a default device changed, the audio system came or went. Several changes may share
    /// one message.
    ///
    /// The receiver can be made at any time. While the service is off it stays silent, and it hears
    /// of the first graph when the service starts.
    pub fn subscribe_graph(&self) -> Receiver<()> {
        self.graph_changes.subscribe()
    }

    /// The deck's devices that exist now.
    pub fn devices(&self) -> Vec<DeckDevice> {
        self.with_router(|router| router.devices().into_keys().collect())
            .unwrap_or_default()
    }

    /// What the router did or could not do.
    pub fn subscribe(&self) -> Receiver<RouterEvent> {
        self.events.subscribe()
    }

    /// The device that stands for `device` now.
    pub fn resolve(&self, device: &DeviceRef, direction: Direction) -> Option<Node> {
        self.with_router(|router| router.resolve(device, direction))
            .ok()
            .flatten()
    }

    /// Does something with the system's default microphone.
    pub fn with_microphone<T>(
        &self,
        action: impl FnOnce(MicControl<'_>) -> Result<T, RoutingError>,
    ) -> Result<T, RoutingServiceError> {
        let router = self.slot.get()?;
        Ok(action(MicControl::new(&**router.backend()))?)
    }

    /// Mutes or unmutes the default microphone, or switches it with `None`. Returns whether it is
    /// muted now.
    pub fn mute_microphone(&self, muted: Option<bool>) -> Result<bool, RoutingServiceError> {
        self.with_microphone(|microphone| match muted {
            Some(muted) => microphone.set_muted(muted).map(|()| muted),
            None => microphone.toggle(),
        })
    }

    /// Sets the microphone to `level` for the applications that the rules allow and silences it for
    /// the others: those that record from the default microphone, and from the deck's own. Returns
    /// how many there are.
    pub fn apply_microphone_rules(
        &self,
        rules: &MicRules,
        level: f32,
    ) -> Result<usize, RoutingServiceError> {
        let router = self.slot.get()?;
        let default = MicControl::new(&**router.backend());
        let mut count = default.apply_rules(rules, level)?;
        let ours = router.resolve(&DeviceRef::Microphone, Direction::Recording);
        if let Some(ours) = ours
            && default.node()?.id != ours.id
        {
            count += default.with_device(ours.id).apply_rules(rules, level)?;
        }
        Ok(count)
    }
}

/// Removes the devices, once nobody uses the router any more.
fn close(mut router: Arc<Router>) {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match Arc::try_unwrap(router) {
            Ok(router) => {
                for error in router.shutdown() {
                    log::error!("while removing the audio devices: {error}");
                }
                return;
            }
            Err(shared) if Instant::now() < until => {
                router = shared;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                log::error!("the audio devices are still in use, and go when that ends");
                return;
            }
        }
    }
}

fn failure(action: &str, error: &RoutingError) -> Diagnostic {
    let problem = format!("cannot {action}: {error}");
    let diagnostic = Diagnostic::warning(ServiceId::Routing, format!("failed:{action}"), problem);
    match error {
        // Both say what helps: a driver, a newer system, or a page of the system's settings.
        RoutingError::Unsupported(PlatformError::Unsupported { hint, .. })
        | RoutingError::Permission { hint, .. } => diagnostic.with_fix(sentence(hint)),
        RoutingError::NameTaken { .. } => {
            diagnostic.with_fix("Close the other rizzy-deck that uses these devices.")
        }
        _ => diagnostic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_macos::Permission;

    #[test]
    fn the_fix_is_that_of_the_error() {
        let action = "move Spotify to Rizzy Deck: Music";
        let denied = RoutingError::Permission {
            what: "record what other applications play".into(),
            hint: Permission::SystemAudio.advice(),
        };
        let fix = failure(action, &denied).fix.unwrap();
        // This is what the button next to it is made from.
        let page = Permission::mentioned_in(&fix).map(Permission::address);
        assert_eq!(page, Some(Permission::SystemAudio.address()));
        assert!(!fix.contains("BlackHole"), "{fix}");

        let hint = "update to macOS 14.6 or newer";
        let old = PlatformError::unsupported("playing applications into mixer channels", hint);
        let fix = failure(action, &old.into()).fix;
        assert_eq!(fix.as_deref(), Some("Update to macOS 14.6 or newer."));
    }
}
