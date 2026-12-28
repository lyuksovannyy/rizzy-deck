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
use deck_core::platform::PlatformError;
use deck_core::settings::{Section as _, SettingsStore};
use deck_routing::{
    DEFAULT_NAMESPACE, DeckDevice, DeviceRef, Direction, Graph, GraphEvent, MicControl, MicRules,
    MicrophoneMute, MicrophoneState, MixerPath, Node, NodeId, RouteMaster, Router, RouterEvent,
    RouterOptions, RoutingBackend, RoutingConfig, RoutingError, RuleOwner, SystemMicrophone,
    is_routable,
};
use std::collections::BTreeMap;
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
    /// What was told last.
    obstacle: Arc<Mutex<Option<Obstacle>>>,
    /// See [`Self::playing`].
    playing: Arc<Mutex<Vec<PlayingApp>>>,
}

/// An application that plays something and can be recorded apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlayingApp {
    /// What it is called.
    pub name: String,
    /// What it is found by, also after a restart: its name, or the file of its program on Windows.
    pub key: String,
}

/// What the rest of the application needs of the devices, besides the settings.
#[derive(Debug, Default)]
struct Demand {
    /// The mixer runs, so somebody records the channels.
    mixer: bool,
    /// Whether the mixer plays its microphone mix into the deck's microphone. `None` while that is
    /// not known.
    feed: Option<bool>,
    /// What else the mixer says about that mix.
    inputs: MicrophoneInputs,
    /// There was a real microphone in it since the mixer or the option was switched on. Whoever takes
    /// it out after that wants to be silent, so the deck's stays the microphone of the system: a call
    /// would hear the real one otherwise.
    had_microphone: bool,
    /// How many [`SoundCopy`] of the desktop there are.
    desktop: usize,
    /// The same for applications, by name.
    apps: BTreeMap<String, usize>,
    /// How sound passes the mixer, for routes that would feed back through it.
    paths: Vec<MixerPath>,
    /// The level and mute of all routes, as the mixer has them.
    route_master: RouteMaster,
    /// Whether all routes have effects.
    route_effects: bool,
}

/// What the microphone mix gets from the inputs of the system.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MicrophoneInputs {
    /// The names of the inputs, and [`DeviceRef::Default`].
    pub recorded: Vec<DeviceRef>,
    /// Whether a microphone is among them, and not only what the computer plays.
    pub has_microphone: bool,
}

impl Default for MicrophoneInputs {
    fn default() -> Self {
        Self {
            recorded: RoutingConfig::default().recorded,
            has_microphone: false,
        }
    }
}

impl Demand {
    fn add(&mut self, copied: &Copied) {
        match copied {
            Copied::Desktop => self.desktop += 1,
            Copied::App(name) => *self.apps.entry(name.clone()).or_default() += 1,
        }
    }

    fn remove(&mut self, copied: &Copied) {
        match copied {
            Copied::Desktop => self.desktop -= 1,
            Copied::App(name) => {
                let count = self.apps.entry(name.clone()).or_default();
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.apps.remove(name);
                }
            }
        }
    }
}

/// Why the application does not even ask the router to make the deck's microphone the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Obstacle {
    MixerOff,
    DevicesOff,
    MicrophoneOff,
    OtherInput,
    OtherOutput,
    NoMicrophone,
}

impl Obstacle {
    fn text(self) -> &'static str {
        match self {
            Self::MixerOff => "the mixer does not run",
            Self::DevicesOff => "the virtual audio devices are switched off in the settings",
            Self::MicrophoneOff => "the virtual microphone is switched off in the settings",
            Self::OtherInput => {
                "another default input is chosen in the settings of the audio devices"
            }
            Self::OtherOutput => {
                "the microphone mix plays into another output. Choose Rizzy Deck Microphone Feed as \
                 its output"
            }
            Self::NoMicrophone => {
                "no microphone is in the microphone mix, so calls would hear only sounds"
            }
        }
    }

    /// `None` for what is reported elsewhere.
    fn diagnostic(self) -> Option<Diagnostic> {
        let fix = match self {
            Self::MixerOff => return None,
            Self::DevicesOff => "Switch on Virtual audio devices in the settings.",
            Self::MicrophoneOff => "Switch on Virtual microphone in the settings.",
            Self::OtherInput => "Clear Default input in the settings.",
            Self::OtherOutput => "Choose it for the microphone mix in the Mixer.",
            Self::NoMicrophone => {
                "Send your microphone to the microphone mix in the Mixer, or allow it there without \
                 one."
            }
        };
        let what = self.text().split(". ").next().unwrap_or_default();
        let problem = format!("Rizzy Deck is not the system microphone: {what}");
        let fix = format!(
            "{fix} If calls need not hear Rizzy Deck, switch off its use as the system microphone."
        );
        Some(Diagnostic::warning(ServiceId::Routing, OBSTACLE, problem).with_fix(fix))
    }
}

/// The key of the [`Obstacle`] among the diagnostics.
const OBSTACLE: &str = "system-microphone";

/// What a [`SoundCopy`] is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Copied {
    /// Everything that plays outside of the mixer's channels.
    Desktop,
    /// What one application plays, by its name.
    App(String),
}

/// While one of these exists, so does an output with a copy of this sound. The applications go on
/// playing where they do.
pub(super) struct SoundCopy {
    routing: Routing,
    copied: Copied,
    /// The name of the input that records it.
    pub monitor: String,
}

impl Drop for SoundCopy {
    fn drop(&mut self) {
        self.routing.demand(|demand| demand.remove(&self.copied));
    }
}

impl Routing {
    /// Whether a problem says why calls do not get the deck as the microphone of the system.
    pub(crate) fn is_about_system_microphone(problem: &Diagnostic) -> bool {
        problem.service == ServiceId::Routing && problem.key == OBSTACLE
    }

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
            obstacle: Arc::default(),
            playing: Arc::default(),
        }
    }

    /// The settings, as far as they apply now.
    fn config(&self, demand: &Demand) -> RoutingConfig {
        let mut config: RoutingConfig = self.settings.get();
        config.enabled &= demand.mixer;
        config.desktop_device = demand.desktop > 0;
        config.mixer_paths.clone_from(&demand.paths);
        config.route_master = demand.route_master;
        config.route_effects = demand.route_effects;
        // A call would hear nothing at all, or nothing of the user.
        config.system_microphone &=
            demand.feed == Some(true) && (demand.had_microphone || config.sounds_only);
        config.recorded.clone_from(&demand.inputs.recorded);
        config.app_devices = demand.apps.keys().cloned().collect();
        config
    }

    fn demand(&self, change: impl FnOnce(&mut Demand)) {
        // Held until the router has it, so that the last change wins.
        let mut demand = lock(&self.demand);
        change(&mut demand);
        // Together with the change that the router hears of, whoever brings it.
        demand.had_microphone &= self.settings.get::<RoutingConfig>().system_microphone;
        demand.had_microphone |= demand.inputs.has_microphone;
        if let Ok(router) = self.slot.get() {
            let config = self.config(&demand);
            if router.config() != config {
                // The router reports each failure anew for the new configuration.
                (self.diagnostics).replace(ServiceId::Routing, "failed:", Vec::new());
                router.set_config(config);
            }
        }
        drop(demand);
        self.tell_obstacle();
    }

    /// Turns the rules that come with the program on, for somebody who has not had a mixer before. Everybody
    /// else is asked on the page App Router: it moves sound that has its place.
    pub(super) fn begin_with_defaults(&self) {
        let is_decided = |config: &RoutingConfig| config.default_rules.enabled.is_some();
        if is_decided(&self.settings.get()) {
            return;
        }
        let result = self.settings.update::<RoutingConfig>(|config| {
            config.default_rules.enabled = Some(true);
        });
        if let Err(error) = result {
            log::warn!("the default rules stay off: {error}");
        }
    }

    /// Creates the devices when the mixer runs, and removes them when it does not.
    pub(super) fn follow_mixer(&self, runs: bool) {
        self.demand(|demand| {
            demand.mixer = runs;
            if !runs {
                demand.feed = None;
                demand.inputs = MicrophoneInputs::default();
                demand.had_microphone = false;
            }
        });
    }

    /// Makes the deck's microphone that of the system when the mixer `plays` into it, and `inputs`
    /// have the user in them.
    pub(super) fn follow_feed(&self, plays: bool, inputs: MicrophoneInputs) {
        self.demand(|demand| {
            demand.feed = Some(plays);
            demand.inputs = inputs;
        });
    }

    fn obstacle(&self) -> Option<Obstacle> {
        let config: RoutingConfig = self.settings.get();
        let demand = lock(&self.demand);
        if !config.system_microphone || self.slot.get().is_err() {
            return None;
        }
        if !demand.mixer {
            Some(Obstacle::MixerOff)
        } else if !config.enabled {
            Some(Obstacle::DevicesOff)
        } else if !config.takes_microphone() {
            Some(Obstacle::OtherInput)
        } else if demand.feed == Some(false) {
            Some(Obstacle::OtherOutput)
        } else if demand.feed.is_some() && !demand.had_microphone && !config.sounds_only {
            Some(Obstacle::NoMicrophone)
        } else if !config.microphone_device
            && config.microphone_sink.is_none()
            && config.microphone_source.is_none()
        {
            Some(Obstacle::MicrophoneOff)
        } else {
            None
        }
    }

    /// Reports an obstacle that is new, and takes back one that is gone.
    fn tell_obstacle(&self) {
        let mut told = lock(&self.obstacle);
        let now = self.obstacle();
        if *told == now {
            return;
        }
        *told = now;
        match now.and_then(Obstacle::diagnostic) {
            Some(diagnostic) => self.diagnostics.report(diagnostic),
            None => self.diagnostics.clear(ServiceId::Routing, OBSTACLE),
        }
        // The state of the router may be the same as before.
        let status = self.system_microphone();
        self.events.publish(RouterEvent::SystemMicrophone(status));
    }

    /// Whether the deck would be the microphone of the system, but for the user, who is not heard in
    /// it. [`RoutingConfig::sounds_only`] allows it all the same.
    pub fn lacks_microphone(&self) -> bool {
        self.obstacle() == Some(Obstacle::NoMicrophone)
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
        if let Some(obstacle) = self.obstacle() {
            return failed(obstacle.text());
        }
        match self.with_router(Router::system_microphone) {
            Err(error) => failed(&error.to_string()),
            // Not told to do it yet.
            Ok(found) if found.state == MicrophoneState::Off => new(MicrophoneState::Waiting),
            Ok(found) => found,
        }
    }

    /// Whether the user is muted in the system, and whether sounds still get through the deck's
    /// microphone. Returns at once. [`RouterEvent::MicrophoneMute`] says when to ask again.
    pub fn microphone_mute(&self) -> MicrophoneMute {
        self.with_router(Router::microphone_mute)
            .unwrap_or_default()
    }

    /// Notes that the voice is out of the microphone mix, or may be in it again.
    pub(super) fn hold_voice(&self, is_held: bool) {
        // Without a router there is no device that waits for it.
        let _ = self.with_router(|router| router.hold_voice(is_held));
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

    /// Notes how sound passes the mixer now.
    pub(super) fn follow_paths(&self, paths: Vec<MixerPath>) {
        self.demand(|demand| demand.paths = paths);
    }

    /// Notes the level and mute of all routes that `read` finds; `None` changes nothing. Cheap enough for a
    /// fader that moves: it is no new configuration, so nothing that failed is tried again.
    ///
    /// `read` runs under the lock, so that of two who come at once the last one has seen what is.
    pub(super) fn set_route_master(&self, read: impl FnOnce() -> Option<RouteMaster>) {
        let mut demand = lock(&self.demand);
        let Some(master) = read().filter(|master| *master != demand.route_master) else {
            return;
        };
        demand.route_master = master;
        if let Ok(router) = self.slot.get() {
            router.set_route_master(master);
        }
    }

    /// Notes whether all routes have effects. As with [`Self::set_route_master`], nothing that failed is
    /// tried again for it.
    pub(super) fn set_route_effects(&self, on: bool) {
        let mut demand = lock(&self.demand);
        if std::mem::replace(&mut demand.route_effects, on) == on {
            return;
        }
        if let Ok(router) = self.slot.get() {
            router.set_route_effects(on);
        }
    }

    /// Whether what plays outside of the mixer can be told from what the mixer plays.
    pub(super) fn can_copy_desktop(&self) -> bool {
        let is_enabled = self.settings.get::<RoutingConfig>().enabled;
        let capabilities = self.with_router(|router| router.backend().capabilities());
        is_enabled && capabilities.is_ok_and(|able| able.port_links && able.virtual_sinks)
    }

    /// The applications that play something now and can be recorded apart. Cheap;
    /// [`Self::subscribe_graph`] says when to ask again.
    pub fn playing(&self) -> Vec<PlayingApp> {
        lock(&self.playing).clone()
    }

    /// Whether [`Self::playing`] can find anybody. On Windows a program is recorded by its file, without
    /// a copy.
    pub fn can_copy_apps(&self) -> bool {
        cfg!(windows) || self.can_copy_desktop()
    }

    /// Looks who plays. Before anybody hears of the new graph.
    fn follow_playing(&self) {
        let playing = match self.graph() {
            Ok(graph) if self.can_copy_apps() => playing_in(&graph),
            _ => Vec::new(),
        };
        *lock(&self.playing) = playing;
    }

    /// Asks for the copy of a sound. `None` where the system cannot send a sound to two outputs, or
    /// where the devices are switched off.
    pub(super) fn copy(&self, copied: Copied) -> Option<SoundCopy> {
        if !self.can_copy_desktop() {
            return None;
        }
        let mut name = None;
        self.demand(|demand| {
            demand.add(&copied);
            let specs = self.config(demand).device_specs(DEFAULT_NAMESPACE);
            let mut specs = specs.into_iter();
            name = specs.find_map(|(device, spec)| {
                let is_it = match (&device, &copied) {
                    (DeckDevice::Desktop, Copied::Desktop) => true,
                    (DeckDevice::App(name), Copied::App(wanted)) => name == wanted,
                    _ => false,
                };
                is_it.then(|| format!("{}.monitor", spec.name))
            });
            if name.is_none() {
                demand.remove(&copied);
            }
        });
        Some(SoundCopy {
            routing: self.clone(),
            copied,
            monitor: name?,
        })
    }

    pub(super) fn start(
        &self,
        open: &Factory<Arc<dyn RoutingBackend>>,
        options: RouterOptions,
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
            Router::start(backend, config, options)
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
        self.follow_playing();
        // Whoever listened before the start has not seen this graph.
        self.graph_changes.publish(());
        // The mixer does not wait for a start that takes long, and may have said something meanwhile.
        self.demand(|_| {});

        let (quit, ended) = flume::bounded::<()>(0);
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("routing".into())
            .spawn(move || this.run(&events, &graph, &changes, &ended));
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Routing, STOP_LIMIT, move || {
            let until = Instant::now() + STOP_LIMIT - STOP_MARGIN;
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the routing thread panicked");
            }
            if let Some(router) = this.slot.stop() {
                close(router, until);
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
                    self.follow_playing();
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

    /// The deck's devices that exist now. Never waits, so the main thread may ask for it.
    pub fn devices(&self) -> Vec<DeckDevice> {
        self.with_router(|router| router.devices().into_keys().collect())
            .unwrap_or_default()
    }

    /// What the router did or could not do.
    pub fn subscribe(&self) -> Receiver<RouterEvent> {
        self.events.subscribe()
    }

    /// The device that stands for `device` now. Never waits, like [`Self::devices`].
    pub fn resolve(&self, device: &DeviceRef, direction: Direction) -> Option<Node> {
        self.with_router(|router| router.resolve(device, direction))
            .ok()
            .flatten()
    }

    /// The rule that has put a stream where it is, for those that a rule is about: see
    /// [`Router::why`]. Never waits, like [`Self::devices`]. [`RouterEvent::WhyChanged`] says when to ask
    /// again.
    pub fn why(&self) -> BTreeMap<NodeId, RuleOwner> {
        self.with_router(Router::why).unwrap_or_default()
    }

    /// Does something with the system's default microphone.
    pub fn with_microphone<T>(
        &self,
        action: impl FnOnce(MicControl<'_>) -> Result<T, RoutingError>,
    ) -> Result<T, RoutingServiceError> {
        let router = self.slot.get()?;
        Ok(action(MicControl::new(&**router.backend()))?)
    }

    /// Mutes or unmutes the user in the system, or switches that with `None`. Returns whether the user
    /// is muted now. Sounds and routes go on, unless the user wants them to be silent as well
    /// ([`RoutingConfig::sounds_while_muted`]).
    pub fn mute_microphone(&self, muted: Option<bool>) -> Result<bool, RoutingServiceError> {
        Ok(self.with_router(|router| router.mute_microphone(muted))??)
    }

    /// Ends the mute of the deck's microphone while it silences sounds, and that of the user where it is
    /// the same one.
    pub fn unmute_sounds(&self) -> Result<(), RoutingServiceError> {
        Ok(self.with_router(Router::unmute_sounds)??)
    }

    /// Whether the deck's microphone can let sounds through while the system has muted it.
    pub fn can_pass_mute(&self) -> bool {
        self.with_router(|router| router.backend().capabilities().sounds_through_mute)
            .unwrap_or_default()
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

/// How much earlier than it has to be the router is done.
const STOP_MARGIN: Duration = Duration::from_millis(700);

/// Removes the devices by this time, once nobody uses the router any more.
fn close(mut router: Arc<Router>, end: Instant) {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match Arc::try_unwrap(router) {
            Ok(router) => {
                let left = end.saturating_duration_since(Instant::now());
                for error in router.shutdown_within(left) {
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

/// Everybody who plays in this graph, except for this program.
fn playing_in(graph: &Graph) -> Vec<PlayingApp> {
    let streams = graph.streams(Direction::Playback);
    let apps = streams.filter(|node| is_routable(node, std::process::id()));
    let mut apps: Vec<PlayingApp> = apps
        .filter_map(|node| {
            let name = match node.app.name.trim() {
                "" => return None,
                name => name.to_owned(),
            };
            let key = match cfg!(windows) {
                true if node.app.binary.is_empty() => return None,
                true => node.app.binary.to_lowercase(),
                false => name.clone(),
            };
            Some(PlayingApp { name, key })
        })
        .collect();
    apps.sort();
    apps.dedup();
    apps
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
