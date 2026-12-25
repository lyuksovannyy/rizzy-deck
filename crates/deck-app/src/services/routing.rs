//! The deck's virtual audio devices, the routing of applications, and the microphone of the system.
//!
//! The devices follow the "routing" section of the settings ([`RoutingConfig`]): an output for
//! every mixer channel, "Rizzy Deck Stream", and the "Rizzy Deck Microphone" that other
//! applications pick as their input. [`super::Audio`] records the channels, plays its microphone mix
//! into the microphone and its stream mix into "Rizzy Deck Stream", which streaming software records.
//!
//! The devices exist while the mixer runs. Without it nobody would hear an application that plays
//! into a channel, so the applications go back to the real output for as long as it is off.
//!
//! The microphone is also the default input of the system while the mixer plays into it, so that a
//! call hears the deck without being told ([`Routing::system_microphone`]). The real microphone that
//! was the default is what the mixer records then; `audio/own.rs` sees to that.
//!
//! The devices are removed when the application quits. After a crash the next start removes them.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{AudioSettings, Factory, Lifecycle, STOP_LIMIT, sentence};
use deck_core::bus::Bus;
use deck_core::flume::{self, Receiver, Selector};
use deck_core::paths::Paths;
use deck_core::platform::PlatformError;
use deck_core::settings::{Section as _, SettingsStore};
use deck_routing::{
    DEFAULT_NAMESPACE, DeckDevice, DeviceRef, Direction, Graph, GraphEvent, MicControl, MicRules,
    MicrophoneState, Node, Router, RouterEvent, RouterOptions, RoutingBackend, RoutingConfig,
    RoutingError, SystemMicrophone,
};
use std::sync::{Arc, Mutex};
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
    demand: Arc<Mutex<Demand>>,
}

/// What the rest of the application needs of the devices, besides the settings.
#[derive(Debug, Default)]
struct Demand {
    /// The mixer runs, so somebody records the channels.
    mixer: bool,
    /// Whether the mixer plays its microphone mix into the deck's microphone. `None` while that is
    /// not known.
    feed: Option<bool>,
    /// How many [`DesktopCopy`] there are.
    desktop: usize,
}

/// While one of these exists, so does an output with a copy of everything that plays outside of the
/// mixer's channels. The applications go on playing where they do.
pub(super) struct DesktopCopy {
    routing: Routing,
    /// The name of the input that records it.
    pub monitor: String,
}

impl Drop for DesktopCopy {
    fn drop(&mut self) {
        self.routing.demand(|demand| demand.desktop -= 1);
    }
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
            demand: Arc::default(),
        }
    }

    /// The settings, as far as they apply now.
    fn config(&self, demand: &Demand) -> RoutingConfig {
        let mut config: RoutingConfig = self.settings.get();
        config.enabled &= demand.mixer;
        config.desktop_device = demand.desktop > 0;
        // A call would hear nothing at all.
        config.system_microphone &= demand.feed == Some(true);
        config
    }

    fn demand(&self, change: impl FnOnce(&mut Demand)) {
        // Held until the router has it, so that the last change wins.
        let mut demand = lock(&self.demand);
        change(&mut demand);
        if let Ok(router) = self.slot.get() {
            let config = self.config(&demand);
            if router.config() != config {
                // The router reports each failure anew for the new configuration.
                (self.diagnostics).replace(ServiceId::Routing, "failed:", Vec::new());
                router.set_config(config);
            }
        }
    }

    /// Creates the devices when the mixer runs, and removes them when it does not.
    pub(super) fn follow_mixer(&self, runs: bool) {
        self.demand(|demand| {
            demand.mixer = runs;
            if !runs {
                demand.feed = None;
            }
        });
    }

    /// Makes the deck's microphone that of the system when the mixer `plays` into it.
    pub(super) fn follow_feed(&self, plays: bool) {
        self.demand(|demand| demand.feed = Some(plays));
    }

    /// Whether the deck's microphone is the one of the system, which real one it stands for, and if
    /// it is not the system's, why. Returns at once. [`RouterEvent::SystemMicrophone`] and a change
    /// of the settings say when to ask again.
    pub fn system_microphone(&self) -> SystemMicrophone {
        let config: RoutingConfig = self.settings.get();
        let new = |state| SystemMicrophone {
            state,
            ..SystemMicrophone::default()
        };
        let failed = |why: &str| new(MicrophoneState::Failed(why.to_owned()));
        if !config.system_microphone {
            return new(MicrophoneState::Off);
        }
        if !config.enabled {
            return failed("the virtual audio devices are switched off in the settings");
        }
        if config.default_source.is_some() && !config.takes_microphone() {
            return failed("another default input is chosen in the settings of the audio devices");
        }
        let feed = lock(&self.demand).feed;
        match self.with_router(Router::system_microphone) {
            Err(error) => failed(&error.to_string()),
            Ok(_) if feed == Some(false) => failed(
                "the microphone mix plays into another output. Choose Rizzy Deck Microphone Feed as \
                 its output",
            ),
            // Not told to do it yet.
            Ok(found) if found.state == MicrophoneState::Off => match config.microphone_device {
                true => new(MicrophoneState::Waiting),
                false => failed("the virtual microphone is switched off in the settings"),
            },
            Ok(found) => found,
        }
    }

    /// Notes the microphone that stays in use when the system is not to be followed, so that the
    /// next run uses it as well.
    fn keep_microphone(&self) {
        let config: RoutingConfig = self.settings.get();
        let inherited = self.system_microphone().inherited;
        let wanted = match (config.follow_system_microphone, &config.fixed_microphone) {
            (true, _) => None,
            (false, Some(fixed)) => Some(fixed.clone()),
            (false, None) => inherited.map(|microphone| microphone.name),
        };
        if wanted != config.fixed_microphone {
            let result = self.settings.update::<RoutingConfig>(|config| {
                config.fixed_microphone = wanted;
            });
            if let Err(error) = result {
                log::warn!("the microphone is not kept for the next start: {error}");
            }
        }
    }

    /// Whether what plays outside of the mixer can be told from what the mixer plays.
    pub(super) fn can_copy_desktop(&self) -> bool {
        let is_enabled = self.settings.get::<RoutingConfig>().enabled;
        let capabilities = self.with_router(|router| router.backend().capabilities());
        is_enabled && capabilities.is_ok_and(|able| able.port_links && able.virtual_sinks)
    }

    /// Asks for the copy of what plays outside of the mixer. `None` where the system cannot send a
    /// sound to two outputs, or where the devices are switched off.
    pub(super) fn copy_desktop(&self) -> Option<DesktopCopy> {
        if !self.can_copy_desktop() {
            return None;
        }
        let mut name = None;
        self.demand(|demand| {
            demand.desktop += 1;
            let specs = self.config(demand).device_specs(DEFAULT_NAMESPACE);
            let mut specs = specs.into_iter();
            name = specs.find_map(|(device, spec)| {
                (device == DeckDevice::Desktop).then(|| format!("{}.monitor", spec.name))
            });
            if name.is_none() {
                demand.desktop -= 1;
            }
        });
        Some(DesktopCopy {
            routing: self.clone(),
            monitor: name?,
        })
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
        let config = {
            let mut demand = lock(&self.demand);
            // The mixer starts next and says so if it cannot.
            demand.mixer = self.settings.get::<AudioSettings>().enabled;
            self.config(&demand)
        };
        let router = open().and_then(|backend| {
            Router::start(backend, config, RouterOptions::for_app(paths))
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
                        RouterEvent::Failed { action, error } => {
                            self.diagnostics.report(failure(action, error));
                        }
                        RouterEvent::Resolved { action } => {
                            let key = format!("failed:{action}");
                            self.diagnostics.clear(ServiceId::Routing, &key);
                        }
                        RouterEvent::SystemMicrophone(_) => self.keep_microphone(),
                        _ => {}
                    }
                    self.events.publish(event);
                }
                Next::Graph => {
                    for _ in graph.try_iter() {}
                    self.graph_changes.publish(());
                }
                Next::Settings(section) if section == RoutingConfig::NAME => {
                    self.demand(|_| {});
                    self.keep_microphone();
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

    /// Makes the default microphone louder or quieter by `delta`, where 1.0 is its whole range.
    /// Returns the level it has now.
    pub fn adjust_microphone(&self, delta: f32) -> Result<f32, RoutingServiceError> {
        self.with_microphone(|microphone| microphone.adjust_volume(delta))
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
            diagnostic.with_fix("Close the other Rizzy Deck that uses these devices.")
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
