//! Keeps the audio graph the way the configuration wants it.

mod failure;
mod microphone;
mod mute;
mod resolve;
mod routes;

pub use microphone::{DirectRecorder, MicrophoneState, RealMicrophone, SystemMicrophone};
pub use mute::MicrophoneMute;

use crate::backend::{GraphEvent, MoveOutcome, RoutingBackend};
use crate::config::{DeckDevice, RoutingConfig};
use crate::device::VirtualDevice;
use crate::error::{Result, RoutingError};
use crate::family::{Families, StreamFamilies};
use crate::graph::{Direction, Graph, Node, NodeId, PortId, pair_ports};
use crate::ownership::{DEFAULT_NAMESPACE, process_start};
use crate::route::{AudioRoute, CarryJob, RouteMaster, RouteStatus};
use crate::rules::{ActiveRule, DeviceRef, PlannedRoute, RouteMode, RuleKind, RuleOwner, decide};
use deck_core::bus::Bus;
use deck_core::fs::Loaded;
use deck_core::paths::Paths;
use failure::{Failure, is_temporary, is_timeout};
use microphone::Takeover;
use mute::{Noted, Passing, Standing};
use parking_lot::Mutex;
use resolve::{device_key, own_node, resolve, resolve_among, unresolved, with_setting};
use routes::{Seen, Work, has_device, route_moves};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Several changes usually come together; this long after the first they are looked at.
const SETTLE: Duration = Duration::from_millis(30);
/// The least time between two looks without a change.
const PAUSE: Duration = Duration::from_millis(100);
/// See [`RouterOptions::linger`].
const LINGER: Duration = Duration::from_secs(10);
/// How long [`Router::shutdown`] may take.
const CLOSE_LIMIT: Duration = Duration::from_secs(4);
/// How often to try to move a stream. One that still refuses is not meant to be moved.
const STREAM_TRIES: u32 = 3;
const DIRECTIONS: [Direction; 2] = [Direction::Playback, Direction::Recording];

/// Where a default that could not be put back is noted.
const fn restore_key(direction: Direction) -> &'static str {
    match direction {
        Direction::Playback => "restore the output",
        Direction::Recording => "restore the input",
    }
}

/// How to run a [`Router`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterOptions {
    /// Starts the internal names of the devices. The same as the namespace of the backend.
    pub namespace: String,
    /// Where to note the previous default devices while they are changed, so that a run after a
    /// crash can restore them.
    pub state_file: Option<PathBuf>,
    /// How long an output with a copy stays without anybody who listens to it. Looking at a page
    /// with levels and leaving it again is not to make devices come and go in the whole session.
    pub linger: Duration,
}

impl Default for RouterOptions {
    fn default() -> Self {
        Self {
            namespace: DEFAULT_NAMESPACE.to_owned(),
            state_file: None,
            linger: LINGER,
        }
    }
}

impl RouterOptions {
    /// The options of the application, with its state directory.
    pub fn for_app(paths: &Paths) -> Self {
        Self {
            state_file: Some(paths.state_dir.join("routing-defaults.json")),
            ..Self::default()
        }
    }
}

/// Something the router did or could not do.
#[derive(Debug, Clone, PartialEq)]
pub enum RouterEvent {
    /// A device of the deck exists now.
    DeviceCreated(DeckDevice, VirtualDevice),
    /// A device of the deck is not used any more. It is removed as soon as nobody plays into it, and
    /// the copy of a sound a moment later, in case somebody asks for it again.
    DeviceRemoved(DeckDevice),
    /// Devices of a crashed run were removed.
    Reclaimed(Vec<String>),
    /// A rule was applied, and the stream is connected to the device. For a stream that is paused
    /// this comes when it plays.
    Routed {
        /// The application.
        app: String,
        /// The device it was moved or copied to.
        device: String,
        /// Move or copy.
        mode: RouteMode,
    },
    /// Something failed. Reported once for each configuration. What may be a matter of time is
    /// tried again after a growing delay, and everything else when the configuration changes.
    Failed {
        /// What was attempted.
        action: String,
        /// Why it failed.
        error: RoutingError,
    },
    /// What was reported as [`Failed`](Self::Failed) works now, or is not asked for any more.
    Resolved {
        /// What was attempted, in the same words.
        action: String,
    },
    /// Something is new about the routes: ask [`Router::route_statuses`] and [`Router::carry_jobs`].
    RoutesChanged,
    /// Something is new about which rules have put streams where they are: ask [`Router::why`].
    WhyChanged,
    /// [`Router::system_microphone`] is different now.
    SystemMicrophone(SystemMicrophone),
    /// [`Router::microphone_mute`] is different now.
    MicrophoneMute(MicrophoneMute),
}

/// Creates the deck's devices, applies the rules to streams as they appear, and puts everything
/// back when dropped.
///
/// A worker thread does the work. When the audio server restarts, it creates the devices anew.
///
/// A rule is applied once to each stream. If the user moves the stream elsewhere afterwards, it
/// stays there. On systems that move whole processes
/// ([`Capabilities::moves_whole_process`](crate::Capabilities::moves_whole_process)) this holds for
/// the process.
///
/// Session managers on Linux remember the device of an application for its next start. The router
/// takes that back when it moves a stream back, but it cannot for an application that has ended
/// before: that one goes to the same channel next time even if the rule is gone, if the channel
/// exists.
///
/// Where virtual devices cannot be created, installed cables stand in for the microphone and then
/// for the stream output. A device, rule or default that finds nothing to use is a
/// [`RouterEvent::Failed`] that says what to install or to set.
///
/// Calls may wait for a change of the graph that is under way, up to a few seconds, so make them
/// outside of the UI thread. Those that say so return at once, whatever the router is doing.
pub struct Router {
    inner: Arc<Inner>,
    worker: Option<JoinHandle<()>>,
}

struct Inner {
    backend: Arc<dyn RoutingBackend>,
    options: RouterOptions,
    config: Mutex<RoutingConfig>,
    /// Held for as long as a round of work takes, which may be seconds.
    state: Mutex<State>,
    /// [`State::devices`] for those who cannot wait for that. Only held for a moment.
    devices: Arc<Mutex<Arc<DeviceMap>>>,
    /// How the routes are doing. Only held for a moment.
    seen: Mutex<Seen>,
    /// See [`Router::set_effects_ready`]. Only held for a moment.
    effects_ready: Mutex<BTreeSet<String>>,
    /// See [`Router::why`] and [`Router::moved`]. Only held for a moment.
    why: Mutex<Reasons>,
    /// What the applications were started by. Held for the time it takes to ask the system, which is some
    /// milliseconds.
    families: Mutex<Families>,
    events: Bus<RouterEvent>,
    /// Makes the worker look at the graph.
    wake: flume::Sender<()>,
    stop: AtomicBool,
    /// The configuration is new: what failed before may work now.
    retry: AtomicBool,
    /// As it was reported last. A lock of its own, so that asking does not wait for the work.
    microphone: Mutex<SystemMicrophone>,
    /// The same.
    mute: Mutex<MicrophoneMute>,
    /// The same, for whoever mutes the user.
    standing: Mutex<Standing>,
    /// Held by whoever does that. Taken before the state.
    muting: Mutex<()>,
    /// That the user was muted by the application, until the router has taken it in.
    noted: Mutex<Option<Noted>>,
    /// Since when the voice is out of the microphone mix.
    held: Mutex<Option<Instant>>,
}

type DeviceMap = BTreeMap<DeckDevice, VirtualDevice>;
type Why = BTreeMap<NodeId, RuleOwner>;

/// What has put the streams where they are.
#[derive(Debug, Default, PartialEq)]
struct Reasons {
    rules: Why,
    others: BTreeMap<NodeId, MovedBy>,
}

/// What comes before the rules when it is decided where a stream goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MovedBy {
    /// An [`AudioRoute`] that takes the stream away from where it was.
    Route,
    /// Somebody has moved it, here or in the mixer of the system. That counts until the stream ends.
    Hand,
}

/// The devices that are for use. Every change is there at once for those who do not wait for the
/// router, so that nobody is given a device which is being removed.
#[derive(Default)]
struct Devices {
    known: DeviceMap,
    shown: Arc<Mutex<Arc<DeviceMap>>>,
}

impl Devices {
    fn change<T>(&mut self, change: impl FnOnce(&mut DeviceMap) -> T) -> T {
        let result = change(&mut self.known);
        *self.shown.lock() = Arc::new(self.known.clone());
        result
    }

    fn insert(&mut self, kind: DeckDevice, device: VirtualDevice) {
        self.change(|known| known.insert(kind, device));
    }

    fn remove(&mut self, kind: &DeckDevice) {
        self.change(|known| known.remove(kind));
    }

    /// Everything there was. None of it is for use any more.
    fn take(&mut self) -> DeviceMap {
        self.change(std::mem::take)
    }
}

impl std::ops::Deref for Devices {
    type Target = DeviceMap;

    fn deref(&self) -> &DeviceMap {
        &self.known
    }
}

#[derive(Default)]
struct State {
    started: bool,
    closed: bool,
    /// There was no session manager the last time.
    unmanaged: bool,
    /// Something did not answer in time, and the rest of the work is still to be done.
    unfinished: bool,
    /// The session manager is new and may not know the default devices.
    check_defaults: bool,
    devices: Devices,
    /// Sinks that nothing asks for any more and that still exist. Nothing is sent to them.
    retired: Vec<Retired>,
    /// No device is created before this time.
    devices_paused: Option<Instant>,
    /// What does not work, by a name for the attempt.
    failed: BTreeMap<String, Failure>,
    /// The attempts among them, as they were reported.
    reported: BTreeSet<String>,
    moves: HashMap<StreamKey, Moved>,
    /// By the serials of the output and input node.
    copies: HashMap<(u64, u64), Copied>,
    /// The defaults to put back. Stays until that has worked.
    defaults: SavedDefaults,
    routes: Work,
    takeover: Takeover,
    passing: Passing,
    /// The input through which the deck's microphone would hear itself, and since when.
    echo: Option<(String, Instant)>,
}

/// A sink that is removed once nobody plays into it.
///
/// To the session manager a sink that goes away under a stream is a headset that was unplugged:
/// WirePlumber then asks every media player with a link to it to pause, even if that was only a copy
/// (`linking.pause-playback`, on by default). So the streams leave first.
#[derive(Clone)]
struct Retired {
    kind: DeckDevice,
    device: VirtualDevice,
    /// It stays at least until then.
    until: Instant,
}

/// What a move is remembered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StreamKey {
    /// The serial of the stream.
    Stream(u64),
    /// Where moving a stream moves the process, its streams may be replaced by others in the
    /// course of that.
    Process {
        id: u32,
        started: u64,
        direction: Direction,
    },
}

/// The streams of applications. Several can have the same key.
type Streams<'a> = HashMap<StreamKey, Vec<&'a Node>>;

struct Moved {
    /// Serial of the device it was moved to.
    device: u64,
    /// Its name. Systems without serials name the target of a stream.
    name: String,
    /// The target it had before.
    previous: Option<String>,
    /// Moved here by hand, which no rule overrides.
    manual: Option<DeviceRef>,
    /// Moved here for an [`AudioRoute`], which comes before rules and earlier moves by hand.
    route: bool,
    /// Told to go there, but not connected to it yet.
    pending: bool,
    /// The session manager is new and may not know about the move.
    check: bool,
    failure: Option<Failure>,
}

impl Moved {
    /// A stream that goes to `device` and had the target `previous`.
    fn new(device: &Node, previous: Option<String>, manual: Option<DeviceRef>) -> Self {
        let mut moved = Self {
            device: device.serial,
            name: device.name.clone(),
            previous: None,
            manual,
            route: false,
            pending: false,
            check: false,
            failure: None,
        };
        // The session manager remembers targets, so this may be one of an earlier run.
        moved.previous = previous.filter(|target| !moved.is_target(target));
        moved
    }

    /// Whether a [`Node::target`] means the device it was moved to.
    fn is_target(&self, target: &str) -> bool {
        is_target(target, self.device, &self.name)
    }

    /// Whether the stream has a target that is not ours: someone else has moved it.
    fn is_overridden(&self, stream: &Node) -> bool {
        stream.target.as_ref().is_some_and(|t| !self.is_target(t))
    }
}

/// What to say of two nodes that stay connected because there was no time, by their serials. Nothing if
/// one of them has ended.
fn left_behind(graph: &Graph, (one, other): (u64, u64)) -> Option<RoutingError> {
    let label = |serial| graph.node_by_serial(serial).map(Node::label);
    let (one, other) = (label(one)?, label(other)?);
    let message = format!("{one} and {other} stay connected: there was no time to undo that");
    Some(RoutingError::NotApplied(message))
}

/// Where a failure to remove a device is noted.
fn removal_key(device: &VirtualDevice) -> String {
    format!("remove {}", device.spec.name)
}

/// How a failure to move a stream is reported.
fn move_action(stream: &Node, device: &Node) -> String {
    format!("move {} to {}", stream.label(), device.label())
}

/// Whether a [`Node::target`] means the device with this serial and name.
fn is_target(target: &str, serial: u64, name: &str) -> bool {
    target == name || target.parse() == Ok(serial)
}

/// A copy of a stream.
struct Copied {
    /// The ports it connects.
    pairs: Vec<(PortId, PortId)>,
    /// Those of them that were not connected before.
    ours: Vec<(PortId, PortId)>,
    failure: Option<Failure>,
}

/// A copy that the rules ask for.
struct WantedCopy {
    output: NodeId,
    input: NodeId,
    stream: NodeId,
    device: NodeId,
}

/// The default devices that were replaced.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct SavedDefaults {
    sink: Option<SavedDefault>,
    source: Option<SavedDefault>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedDefault {
    /// What was configured before; `None` if nothing was.
    previous: Option<String>,
    /// What the router set.
    set: String,
    /// The default microphone for calls before that, where there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calls: Option<String>,
}

impl SavedDefaults {
    fn slot(&mut self, direction: Direction) -> &mut Option<SavedDefault> {
        match direction {
            Direction::Playback => &mut self.sink,
            Direction::Recording => &mut self.source,
        }
    }
}

impl Router {
    /// Starts routing. Returns at once; [`reconcile`](Self::reconcile) waits for the devices.
    pub fn start(
        backend: Arc<dyn RoutingBackend>,
        config: RoutingConfig,
        options: RouterOptions,
    ) -> Result<Self> {
        // One pending wake-up is enough.
        let (wake, woken) = flume::bounded(1);
        let _ = wake.try_send(());
        let state = State::default();
        let inner = Arc::new(Inner {
            families: Mutex::new(Families::new(backend.processes())),
            backend,
            options,
            config: Mutex::new(config),
            devices: state.devices.shown.clone(),
            state: Mutex::new(state),
            seen: Mutex::default(),
            effects_ready: Mutex::default(),
            why: Mutex::default(),
            events: Bus::new(),
            wake,
            stop: AtomicBool::new(false),
            retry: AtomicBool::new(false),
            microphone: Mutex::default(),
            mute: Mutex::default(),
            standing: Mutex::default(),
            muting: Mutex::default(),
            noted: Mutex::default(),
            held: Mutex::default(),
        });
        let worker = {
            let inner = inner.clone();
            let graph_events = inner.backend.subscribe();
            std::thread::Builder::new()
                .name("audio-router".to_owned())
                .spawn(move || inner.work(&woken, &graph_events))
                .map_err(|e| RoutingError::Os {
                    call: "spawn",
                    message: e.to_string(),
                })?
        };
        Ok(Self {
            inner,
            worker: Some(worker),
        })
    }

    /// The audio system, for volumes, links and the graph.
    pub fn backend(&self) -> &Arc<dyn RoutingBackend> {
        &self.inner.backend
    }

    /// Reports what the router does. Returns at once.
    pub fn subscribe(&self) -> flume::Receiver<RouterEvent> {
        self.inner.events.subscribe()
    }

    /// The configuration in effect. Returns at once.
    pub fn config(&self) -> RoutingConfig {
        self.inner.config()
    }

    /// Changes the configuration. The worker creates and removes devices and applies the rules
    /// accordingly. Returns at once.
    pub fn set_config(&self, config: RoutingConfig) {
        *self.inner.config.lock() = config;
        self.inner.retry.store(true, Ordering::Release);
        self.inner.wake();
    }

    /// How each [`AudioRoute`] is doing, by its id. Returns at once.
    pub fn route_statuses(&self) -> BTreeMap<String, RouteStatus> {
        self.inner.seen.lock().statuses.clone()
    }

    /// The routes that whoever runs the router has to carry, because the audio system cannot. Returns
    /// at once.
    pub fn carry_jobs(&self) -> Vec<CarryJob> {
        self.inner.seen.lock().jobs.clone()
    }

    /// What would become of a route if it was added now, or changed if there is one with its id.
    /// [`RoutingError::Feedback`] says that its sound would come back to where it is taken from.
    pub fn check_route(&self, route: &AudioRoute) -> Result<RouteStatus> {
        self.inner.try_route(route)
    }

    /// Changes the volume and mute of a route, without trying again what failed. For following a
    /// slider. Returns at once.
    pub fn set_route_level(&self, id: &str, volume: u16, muted: bool) {
        let mut config = self.inner.config.lock();
        if let Some(route) = config.routes.iter_mut().find(|route| route.id == id) {
            route.volume = volume.min(crate::route::MAX_ROUTE_VOLUME);
            route.muted = muted;
        }
        drop(config);
        self.inner.wake();
    }

    /// Changes the level and mute of all routes together, without trying again what failed. To all of them it
    /// is what [`Self::set_route_level`] is to one. Returns at once.
    pub fn set_route_master(&self, master: RouteMaster) {
        let mut config = self.inner.config.lock();
        if std::mem::replace(&mut config.route_master, master) == master {
            return;
        }
        drop(config);
        self.inner.wake();
    }

    /// Says whether all routes have effects, without trying again what failed. [`CarryJob::effects`] says
    /// who applies them. Returns at once.
    pub fn set_route_effects(&self, on: bool) {
        let mut config = self.inner.config.lock();
        if std::mem::replace(&mut config.route_effects, on) == on {
            return;
        }
        drop(config);
        self.inner.wake();
    }

    /// Whoever carries the jobs says for which routes the [detour](crate::CarryEffects::Detour) through the effects
    /// works now, by their ids. The others are heard without effects, so that a route is never silent
    /// because of them. Returns at once.
    pub fn set_effects_ready(&self, routes: BTreeSet<String>) {
        let mut ready = self.inner.effects_ready.lock();
        if std::mem::replace(&mut *ready, routes) == *ready {
            return;
        }
        drop(ready);
        self.inner.wake();
    }

    /// The rule that has put a stream where it plays or records, or that leaves it where the system puts it: one
    /// of [`RoutingConfig::rules`], or of the [`default_rules`](crate::default_rules). Returns at once.
    ///
    /// A stream is not in here if no rule is about it, or if something else comes first: an
    /// [`AudioRoute`], or somebody who has moved it, here or in the mixer of the system. Rules that copy
    /// are not in here either.
    ///
    /// This is as of the last look at the graph and the configuration, which is a moment after either
    /// has changed. [`RouterEvent::WhyChanged`] says when to ask again.
    pub fn why(&self) -> BTreeMap<NodeId, RuleOwner> {
        self.inner.why.lock().rules.clone()
    }

    /// The streams that something else than a rule has put where they are, as far as this router knows:
    /// one that was moved in the mixer of the system and that no rule is about is not in here. No stream is
    /// in [`Self::why`] as well. Returns at once, and [`RouterEvent::WhyChanged`] is for this, too.
    pub fn moved(&self) -> BTreeMap<NodeId, MovedBy> {
        self.inner.why.lock().others.clone()
    }

    /// What the applications that play or record now were started by, for
    /// [`RoutingRule::matches`](crate::RoutingRule::matches) and [`launcher_of`](crate::launcher_of).
    /// Streams without a process that is known are not in here.
    ///
    /// This asks the system about processes it has not seen, so call it outside of the UI thread. The
    /// router itself asks only while a rule for a launcher is on.
    pub fn families(&self) -> StreamFamilies {
        let graph = self.inner.backend.graph();
        let mut families = self.inner.families.lock();
        families.of_streams(&graph, std::process::id())
    }

    /// Brings the audio graph in line with the configuration now and returns everything that does
    /// not work at present, whether it failed now or before. The worker does the same after every
    /// change.
    ///
    /// If the audio system does not keep up, this returns with that error, and the worker goes on.
    pub fn reconcile(&self) -> Vec<RoutingError> {
        let errors = self.inner.reconcile();
        if self.inner.next_attempt().is_some() {
            self.inner.wake();
        }
        errors
    }

    /// What does not work at present, each with what was attempted, in the words of
    /// [`RouterEvent::Failed`]. For those who subscribed late.
    pub fn failures(&self) -> Vec<(String, RoutingError)> {
        let mut state = self.inner.state.lock();
        let failures = state.failures();
        failures
            .map(|f| (f.action.clone(), f.error.clone()))
            .collect()
    }

    /// Whether the deck's microphone is the default input of the system, and which real one it
    /// stands for. Returns at once.
    pub fn system_microphone(&self) -> SystemMicrophone {
        self.inner.microphone.lock().clone()
    }

    /// Whether the user is muted, and whether sounds still get through the deck's microphone. Returns at
    /// once.
    pub fn microphone_mute(&self) -> MicrophoneMute {
        *self.inner.mute.lock()
    }

    /// Whoever plays into the deck's microphone says whether the voice is kept out of that. Only then
    /// does a muted microphone let the other sounds through. Returns at once.
    pub fn hold_voice(&self, is_held: bool) {
        let mut held = self.inner.held.lock();
        match is_held {
            true if held.is_some() => return,
            true => *held = Some(Instant::now()),
            false => *held = None,
        }
        drop(held);
        self.inner.wake();
    }

    /// Mutes or unmutes the user, or switches that with `None`, and returns whether the user is muted
    /// now. This is the mute of the default microphone. Where that would silence the sounds as well,
    /// although [`RoutingConfig::sounds_while_muted`] is on, it is the one of the real microphone. The user
    /// is silent at once, in what routes and mixes make of the real microphone as well. To unmute waits for
    /// a change that is under way.
    pub fn mute_microphone(&self, muted: Option<bool>) -> Result<bool> {
        self.inner.mute_user(muted)
    }

    /// Ends the mute of the deck's microphone, for [`MicrophoneMute::blocks_sounds`]. While it is the
    /// microphone of the system, that unmutes the user; otherwise the real microphone stays as it is.
    pub fn unmute_sounds(&self) -> Result<()> {
        self.inner.unmute_sounds()
    }

    /// The virtual devices that exist and are for use. Returns at once.
    pub fn devices(&self) -> BTreeMap<DeckDevice, VirtualDevice> {
        self.inner.shown_devices().as_ref().clone()
    }

    /// The node behind a device of the deck, whether virtual or an existing device in its place.
    /// Returns at once.
    ///
    /// The mixer records a channel from the monitor of
    /// `resolve(Channel(id), Playback)`, and plays the processed microphone into
    /// `resolve(Microphone, Playback)`.
    pub fn resolve(&self, device: &DeviceRef, direction: Direction) -> Option<Node> {
        let graph = self.inner.backend.graph();
        let (config, devices) = (self.config(), self.inner.shown_devices());
        let id = resolve_among(&graph, &config, &devices, device, direction)?;
        graph.node(id).cloned()
    }

    /// Moves a stream by hand. Rules leave it alone from then on, as long as the device is
    /// configured; `None` puts it back where it was and lets rules apply again.
    ///
    /// [`MoveOutcome::Pending`] means that the stream is paused and goes there when it plays.
    pub fn move_stream(&self, stream: NodeId, device: Option<&DeviceRef>) -> Result<MoveOutcome> {
        let result = self.inner.move_by_hand(stream, device);
        self.inner.wake();
        result
    }

    /// Puts everything back and returns what failed. Dropping the router does the same and logs
    /// failures. Takes 4 seconds at most, however slow the audio system is.
    pub fn shutdown(self) -> Vec<RoutingError> {
        self.shutdown_within(CLOSE_LIMIT)
    }

    /// Like [`shutdown`](Self::shutdown), with another limit. When time runs out, the devices are
    /// removed all the same, even if something still plays into them.
    pub fn shutdown_within(mut self, limit: Duration) -> Vec<RoutingError> {
        self.close(limit)
    }

    fn close(&mut self, limit: Duration) -> Vec<RoutingError> {
        let now = Instant::now();
        self.inner.stop.store(true, Ordering::Release);
        self.inner.wake();
        let Some(worker) = self.worker.take() else {
            // It was closed before.
            return Vec::new();
        };
        // Half of the time is for removing the devices, which nobody else would do.
        let halfway = now + limit / 2;
        self.inner.backend.set_deadline(Some(halfway));
        let _ = worker.join();
        let errors = self.inner.teardown(halfway, now + limit);
        self.inner.backend.set_deadline(None);
        errors
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        for error in self.close(CLOSE_LIMIT) {
            log::warn!("while closing audio routing: {error}");
        }
    }
}

impl Inner {
    /// The configuration in effect.
    fn config(&self) -> RoutingConfig {
        self.config.lock().clone()
    }

    fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    /// The devices that are for use, without waiting for the worker.
    fn shown_devices(&self) -> Arc<DeviceMap> {
        self.devices.lock().clone()
    }

    fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn work(&self, woken: &flume::Receiver<()>, graph_events: &flume::Receiver<GraphEvent>) {
        enum Input {
            Woken,
            Graph(GraphEvent),
            Retry,
            Closed,
        }
        loop {
            let selector = flume::Selector::new()
                .recv(woken, |r| r.map_or(Input::Closed, |()| Input::Woken))
                .recv(graph_events, |r| r.map_or(Input::Closed, Input::Graph));
            let input = match self.next_attempt() {
                Some(at) => {
                    let at = at.max(Instant::now() + PAUSE);
                    selector.wait_deadline(at).unwrap_or(Input::Retry)
                }
                None => selector.wait(),
            };
            if self.is_stopping() || matches!(input, Input::Closed) {
                return;
            }
            std::thread::sleep(SETTLE);
            let mut lost = matches!(input, Input::Graph(GraphEvent::Disconnected));
            let mut again = matches!(input, Input::Graph(GraphEvent::ProblemsChanged));
            let _ = woken.try_recv();
            for event in graph_events.try_iter() {
                lost |= event == GraphEvent::Disconnected;
                again |= event == GraphEvent::ProblemsChanged;
            }
            if self.is_stopping() {
                return;
            }
            if lost {
                // Everything went away with the server, and serials start anew.
                let state = &mut *self.state.lock();
                state.devices.take();
                state.retired.clear();
                state.devices_paused = None;
                state.moves.clear();
                state.copies.clear();
                state.failed.clear();
                state.routes = Work::default();
                state.check_defaults = true;
                state.takeover.lose();
                state.passing = Passing::default();
                state.echo = None;
            }
            if again {
                self.state.lock().failures().for_each(Failure::retry_now);
            }
            self.reconcile();
        }
    }

    /// When there is something to do without a change of the graph.
    fn next_attempt(&self) -> Option<Instant> {
        let mut state = self.state.lock();
        if state.unfinished {
            return Some(Instant::now());
        }
        let takeover = state.takeover.wake_at();
        let echo = state.echo_at();
        let passing = state.passing.wake_at();
        // Nothing is removed while there is no session manager.
        let retired = state.next_removal().filter(|_| !state.unmanaged);
        let failures = state.failures().filter_map(|f| f.retry_at());
        let failures = failures.chain(takeover).chain(echo);
        failures.chain(passing).chain(retired).min()
    }

    fn reconcile(&self) -> Vec<RoutingError> {
        const MANAGER: &str = "session manager";
        let state = &mut *self.state.lock();
        if state.closed {
            return Vec::new();
        }
        if self.retry.swap(false, Ordering::AcqRel) {
            state.failed.clear();
            state.start_over();
        }
        state.unfinished = false;
        let config = self.config.lock().clone();
        let graph = self.backend.graph();
        if !graph.has_session_manager {
            // Nothing would connect the devices or follow a request.
            state.unmanaged = true;
            state.failed.retain(|_, f| f.retry_at().is_none());
            let error = RoutingError::Unavailable(if graph.nodes.is_empty() {
                "routing starts when it is back".to_owned()
            } else {
                "no session manager such as WirePlumber is running".to_owned()
            });
            self.note(&mut state.failed, MANAGER, "route audio", error);
            self.tell_resolved(state);
            self.suspend_routes(&config);
            self.show_why(Reasons::default());
            return state.errors(Vec::new());
        }
        state.failed.remove(MANAGER);
        if std::mem::take(&mut state.unmanaged) {
            state.start_over();
            state.check_defaults = true;
            state.moves.values_mut().for_each(|m| m.check = true);
        }
        let mut errors = Vec::new();
        if !state.started {
            state.started = true;
            self.recover(state, &mut errors);
        }
        // Each step stops when the system does not keep up, and lets others have the state before
        // it goes on.
        let finished = self.sync_devices(&config, state)
            && self.sync_defaults(&config, state)
            && self.sync_mute(&config, state)
            && self.sync_routes(&config, state, &mut errors)
            && self.remove_retired(state);
        state.unfinished = !finished && !self.is_stopping();
        if finished {
            state.failures().for_each(Failure::postpone);
        }
        self.tell_resolved(state);
        state.errors(errors)
    }

    /// Reports what was a failure at the last look and is none now.
    fn tell_resolved(&self, state: &mut State) {
        let now = state.failures().map(|f| f.action.clone()).collect();
        let before = std::mem::replace(&mut state.reported, now);
        for action in before.difference(&state.reported) {
            let action = action.clone();
            self.events.publish(RouterEvent::Resolved { action });
        }
        self.show_standing(&self.config(), state);
        self.tell_microphone(state);
    }

    /// Reports a failure, unless it is the same as before.
    fn failure(
        &self,
        earlier: Option<&Failure>,
        limit: u32,
        action: &str,
        error: RoutingError,
    ) -> Failure {
        if earlier.is_some_and(|f| f.tries > 0 && f.error == error) {
            log::debug!("still cannot {action}: {error}");
        } else {
            self.report(action, &error);
        }
        Failure::new(action, error, earlier, limit)
    }

    /// Keeps a failure in mind under a name for the attempt.
    fn note(
        &self,
        failed: &mut BTreeMap<String, Failure>,
        key: &str,
        action: &str,
        error: RoutingError,
    ) {
        let failure = self.failure(failed.get(key), u32::MAX, action, error);
        failed.insert(key.to_owned(), failure);
    }

    /// Reports a failure that is not tried again.
    fn fail(&self, action: &str, error: RoutingError, errors: &mut Vec<RoutingError>) {
        self.report(action, &error);
        errors.push(error);
    }

    fn report(&self, action: &str, error: &RoutingError) {
        log::warn!("cannot {action}: {error}");
        self.events.publish(RouterEvent::Failed {
            action: action.to_owned(),
            error: error.clone(),
        });
    }

    /// Cleans up after a run that did not end properly.
    fn recover(&self, state: &mut State, errors: &mut Vec<RoutingError>) {
        if let Some(file) = &self.options.state_file {
            match deck_core::fs::load_json_or_set_aside::<SavedDefaults>(file) {
                Ok(Loaded::Read(saved)) => {
                    state.defaults = saved;
                    self.restore_defaults(&DIRECTIONS, state);
                }
                Ok(Loaded::Missing | Loaded::SetAside(_)) => {}
                Err(error) => log::warn!("ignoring the saved default devices: {error}"),
            }
        }
        match self.backend.reclaim_stale() {
            Ok(names) if names.is_empty() => {}
            Ok(names) => drop(self.events.publish(RouterEvent::Reclaimed(names))),
            Err(error) => self.fail("remove devices of an earlier run", error, errors),
        }
    }

    /// Creates and removes devices. Returns `false` if it had to stop early.
    fn sync_devices(&self, config: &RoutingConfig, state: &mut State) -> bool {
        let capabilities = self.backend.capabilities();
        let mut specs = config.device_specs(&self.options.namespace);
        if !capabilities.virtual_sources {
            // Missing for the same reason as the microphone, which people know by its name.
            specs.retain(|(device, _)| *device != DeckDevice::MicrophoneFeed);
        }
        specs.retain(|(device, _)| has_device(device, config, &capabilities));
        let mut unwanted: Vec<_> = state
            .devices
            .iter()
            .filter(|(device, existing)| {
                !specs
                    .iter()
                    .any(|(d, s)| d == *device && *s == existing.spec)
            })
            .map(|(device, existing)| (device.clone(), existing.clone()))
            .collect();
        unwanted.sort_by_key(|(device, _)| *device == DeckDevice::Silence);
        if (unwanted.iter()).any(|(device, _)| *device == DeckDevice::Microphone) {
            self.carry_last_mute(config, state);
            let is_replaced = (specs.iter()).any(|(device, _)| *device == DeckDevice::Microphone);
            if let Some(saved) = state.defaults.source.as_ref().filter(|_| !is_replaced) {
                // The default goes back only after the device is gone.
                self.keep_muted(saved);
            }
        }
        for (kind, device) in unwanted {
            state.devices.remove(&kind);
            let linger = match kind {
                // Whoever compares the sound with and without effects switches back in a moment.
                DeckDevice::Desktop | DeckDevice::App(_) | DeckDevice::RouteEffects(_) => {
                    self.options.linger
                }
                _ => Duration::ZERO,
            };
            self.events
                .publish(RouterEvent::DeviceRemoved(kind.clone()));
            state.retired.push(Retired {
                kind,
                device,
                until: Instant::now() + linger,
            });
        }
        // The same device again, before it was gone.
        for (kind, spec) in &specs {
            let same = |r: &Retired| r.kind == *kind && r.device.spec == *spec;
            if let Some(index) = state.retired.iter().position(same) {
                let Retired { device, .. } = state.retired.remove(index);
                state.failed.remove(&removal_key(&device));
                if own_node(&self.backend.graph(), &device).is_some() {
                    state.devices.insert(kind.clone(), device.clone());
                    self.events
                        .publish(RouterEvent::DeviceCreated(kind.clone(), device));
                }
            }
        }
        // Nobody is paused when a microphone goes. It goes before any output is emptied, which takes a
        // while: until then it would be the microphone of the system, and nobody would look at its mute.
        let is_microphone = |retired: &Retired| {
            let spec = &retired.device.spec;
            spec.direction == Direction::Recording
        };
        // A name is needed for the next device.
        let is_in_the_way = |retired: &Retired| {
            let spec = &retired.device.spec;
            specs.iter().any(|(_, s)| s.name == spec.name)
        };
        if !self.remove_devices(state, is_microphone) || !self.remove_devices(state, is_in_the_way)
        {
            return false;
        }

        // One that keeps failing must not keep the others from being created.
        let tries = |device: &DeckDevice| {
            let failure = state.failed.get(&device_key(device));
            failure.map_or(0, |f| f.tries)
        };
        specs.sort_by_cached_key(|(device, _)| tries(device));
        let names: BTreeSet<DeckDevice> = specs.iter().map(|(d, _)| d.clone()).collect();
        for (device, spec) in specs {
            if self.is_stopping() {
                return false;
            }
            let key = device_key(&device);
            let can_create = match spec.direction {
                Direction::Playback => {
                    let is_private =
                        matches!(device, DeckDevice::Channel(_) | DeckDevice::Route(_));
                    capabilities.virtual_sinks && (is_private || !capabilities.private_sinks)
                }
                Direction::Recording => capabilities.virtual_sources,
            };
            let graph = self.backend.graph();
            let existing = state.devices.get(&device);
            let exists = existing.is_some_and(|d| own_node(&graph, d).is_some())
                // An installed cable takes its place.
                || !can_create
                    && device.reference().is_some_and(|device| {
                        resolve(&graph, config, state, &device, spec.direction).is_some()
                    });
            if exists {
                state.failed.remove(&key);
                continue;
            }
            // Without it a bus could become the default output.
            let is_early = matches!(device, DeckDevice::Route(_) | DeckDevice::RouteEffects(_))
                && names.contains(&DeckDevice::Silence)
                && !state.devices.contains_key(&DeckDevice::Silence);
            if is_early {
                continue;
            }
            // One that could not be removed has the name.
            let is_taken = (state.retired.iter()).any(|r| r.device.spec.name == spec.name);
            let paused = state.devices_paused.is_some_and(|at| at > Instant::now());
            if is_taken || paused || state.failed.get(&key).is_some_and(Failure::blocks) {
                continue;
            }
            state.devices.remove(&device);
            match self.backend.create_device(&spec) {
                Ok(created) => {
                    state.failed.remove(&key);
                    state.devices.insert(device.clone(), created.clone());
                    let event = RouterEvent::DeviceCreated(device, created);
                    self.events.publish(event);
                }
                Err(error) => {
                    let timeout = is_timeout(&error);
                    let action = format!("create {}", spec.description);
                    let error = with_setting(error, &device);
                    self.note(&mut state.failed, &key, &action, error);
                    if timeout {
                        state.devices_paused = state.failed[&key].retry_at();
                        return false;
                    }
                }
            }
        }
        self.check_devices(config, state, &names);

        self.link_microphone(config, state)
    }

    /// Removes the sinks that nothing plays into any more. Returns `false` if it had to stop early.
    fn remove_retired(&self, state: &mut State) -> bool {
        let now = Instant::now();
        self.remove_devices(state, |retired| retired.until <= now)
    }

    /// Removes those of the retired devices that `is_due` picks. Returns `false` if it had to stop
    /// early.
    fn remove_devices(&self, state: &mut State, is_due: impl Fn(&Retired) -> bool) -> bool {
        if self.is_stopping() {
            return false;
        }
        let due = state.retired.iter().filter(|retired| is_due(retired));
        let due = due.map(|retired| retired.device.clone());
        let due: Vec<_> = due
            .filter(|device| {
                let failure = state.failed.get(&removal_key(device));
                !failure.is_some_and(Failure::blocks)
            })
            .collect();
        if due.is_empty() {
            return true;
        }
        let mut in_time = true;
        for (device, result) in due.iter().zip(self.backend.remove_devices(&due)) {
            let key = removal_key(device);
            match result {
                Ok(()) => {
                    state.failed.remove(&key);
                    state.retired.retain(|r| r.device.serial != device.serial);
                }
                Err(error) => {
                    let timeout = is_timeout(&error);
                    let action = format!("remove {}", device.spec.description);
                    self.note(&mut state.failed, &key, &action, error);
                    in_time &= !timeout;
                }
            }
        }
        in_time
    }

    /// Reports the existing devices that are to be used in place of virtual ones and are missing.
    /// `created` are the virtual ones.
    fn check_devices(
        &self,
        config: &RoutingConfig,
        state: &mut State,
        created: &BTreeSet<DeckDevice>,
    ) {
        if !config.enabled {
            return;
        }
        let channels = config.channels.iter().filter(|c| c.enabled);
        let mut wanted: Vec<_> = channels
            .map(|c| (DeckDevice::Channel(c.id.clone()), Direction::Playback))
            .collect();
        if config.stream_device {
            wanted.push((DeckDevice::Stream, Direction::Playback));
        }
        if config.microphone_sink.is_some() || config.microphone_source.is_some() {
            wanted.push((DeckDevice::MicrophoneFeed, Direction::Playback));
            wanted.push((DeckDevice::Microphone, Direction::Recording));
        }
        let graph = self.backend.graph();
        for (device, direction) in wanted {
            if created.contains(&device) {
                continue;
            }
            let key = format!("existing {device:?}");
            let Some(reference) = device.reference() else {
                continue;
            };
            if resolve(&graph, config, state, &reference, direction).is_some() {
                state.failed.remove(&key);
            } else if !state.failed.contains_key(&key) {
                let error = unresolved(config, state, &reference, direction);
                let error = error.unwrap_or_else(|| {
                    let text = "its id is empty or the same as that of another channel";
                    RoutingError::Invalid(text.to_owned())
                });
                let action = format!("use {reference} ({direction:?})");
                self.note(&mut state.failed, &key, &action, error);
            }
        }
    }

    /// Changes and restores the default devices. Returns `false` if it had to stop early.
    fn sync_defaults(&self, config: &RoutingConfig, state: &mut State) -> bool {
        for (direction, wanted) in [
            (Direction::Playback, &config.default_sink),
            (Direction::Recording, &config.default_source),
        ] {
            if self.is_stopping() {
                return false;
            }
            if direction == Direction::Recording {
                if config.takes_microphone() {
                    if !self.sync_microphone(config, state) {
                        return false;
                    }
                    continue;
                }
                let was_on_trial = state.takeover.is_on_trial();
                self.carry_last_mute(config, state);
                state.takeover = Takeover::default();
                *self.noted.lock() = None;
                if was_on_trial && !self.link_microphone(config, state) {
                    return false;
                }
            }
            let graph = self.backend.graph();
            let wanted = wanted
                .as_ref()
                .filter(|device| config.enabled && **device != DeviceRef::Default);
            let Some(wanted) = wanted else {
                self.restore_defaults(&[direction], state);
                continue;
            };
            let missing = format!("default device {direction:?}");
            let node = resolve(&graph, config, state, wanted, direction);
            let Some(node) = node.and_then(|id| graph.node(id)) else {
                if !state.failed.contains_key(&missing)
                    && let Some(error) = unresolved(config, state, wanted, direction)
                {
                    let action = format!("make {wanted} the default device");
                    self.note(&mut state.failed, &missing, &action, error);
                }
                continue;
            };
            state.failed.remove(&missing);
            // The session manager has not looked at the devices yet.
            if graph.defaults.get(direction).is_none() {
                continue;
            }
            let key = format!("default {}", node.name);
            let failure = state.failed.get(&key);
            let configured = graph.configured_defaults.get(direction);
            let saved = state.defaults.slot(direction).as_ref();
            // Agreed to at first, and then the user has refused the permission it takes.
            let problem = match saved.is_some_and(|s| s.set == node.name) {
                true => self.backend.device_problem(node.id),
                false => None,
            };
            if let Some(error) = problem {
                if failure.is_none_or(|f| f.error != error || !f.blocks()) {
                    let action = format!("make {} the default", node.label());
                    self.note(&mut state.failed, &key, &action, error);
                }
                continue;
            }
            // Set once: a choice the user makes afterwards stays.
            let is_set = saved.is_some_and(|s| s.set == node.name)
                && failure.is_none()
                && !(state.check_defaults && configured.is_none());
            if is_set || failure.is_some_and(Failure::blocks) {
                continue;
            }
            let previous = match saved {
                Some(saved) => saved.previous.clone(),
                None if configured == Some(&node.name) => continue,
                None => configured.map(str::to_owned),
            };
            let set = node.name.clone();
            let calls = saved.and_then(|s| s.calls.clone());
            *state.defaults.slot(direction) = Some(SavedDefault {
                previous,
                set,
                calls,
            });
            // Noted before the change, in case of a crash right after it.
            if config.restore_defaults {
                self.save_defaults(&state.defaults);
            }
            match self.backend.set_default(direction, Some(&node.name)) {
                Ok(()) => {
                    state.failed.remove(&key);
                    self.forget_restoring(direction, state);
                }
                Err(error) => {
                    let timeout = is_timeout(&error);
                    let action = format!("make {} the default", node.label());
                    self.note(&mut state.failed, &key, &action, error);
                    if timeout {
                        return false;
                    }
                }
            }
        }
        state.check_defaults = false;
        true
    }

    /// Puts back the defaults that are still the ones the router set. What does not work stays noted,
    /// for the next attempt and the next run.
    fn restore_defaults(&self, directions: &[Direction], state: &mut State) {
        for direction in directions {
            let key = restore_key(*direction);
            let Some(saved) = state.defaults.slot(*direction).clone() else {
                state.failed.remove(key);
                continue;
            };
            if state.failed.get(key).is_some_and(Failure::blocks) {
                continue;
            }
            match self.restore_default(*direction, &saved) {
                Ok(()) => {
                    *state.defaults.slot(*direction) = None;
                    state.failed.remove(key);
                }
                Err(error) => {
                    let action = "restore the default audio device";
                    self.note(&mut state.failed, key, action, error);
                    if let Some(failure) = state.failed.get_mut(key) {
                        failure.keep_trying();
                    }
                }
            }
            self.save_defaults(&state.defaults);
        }
    }

    /// The default to put back is another matter now.
    fn forget_restoring(&self, direction: Direction, state: &mut State) {
        state.failed.remove(restore_key(direction));
    }

    fn save_defaults(&self, defaults: &SavedDefaults) {
        let Some(file) = &self.options.state_file else {
            return;
        };
        if *defaults == SavedDefaults::default() {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    log::warn!("cannot remove {}: {e}", file.display());
                }
                _ => {}
            }
        } else if let Err(error) = deck_core::fs::save_json(file, defaults) {
            log::warn!("cannot note the default devices: {error}");
        }
    }

    /// Applies the rules. Returns `false` if it had to stop early.
    fn sync_routes(
        &self,
        config: &RoutingConfig,
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) -> bool {
        let graph = self.backend.graph();
        self.follow_streams(&graph, config, state);
        let planned = self.plan_audio_routes(&graph, config, state, false);
        self.forget_effects(&planned);
        let forced = route_moves(&planned);
        let mut rules = if config.enabled {
            config.active_rules()
        } else {
            Vec::new()
        };
        rules.retain(|active| active.rule.enabled);
        self.check_rules(&graph, config, &mut rules, state);
        let own = std::process::id();
        let mut defaults = config.active_defaults();
        if !self.backend.capabilities().move_playback {
            // Nobody has asked for them, so that is no failure.
            defaults.clear();
        }
        let is_for_games = (rules.iter()).any(|active| active.rule.kind() == RuleKind::Launcher)
            || (defaults.iter()).any(|active| active.rule.kind() == RuleKind::Launcher);
        let families = self.families_for(&graph, is_for_games);
        let mut decision = decide(
            &graph,
            &families,
            &rules,
            &defaults,
            own,
            |device, direction| resolve(&graph, config, state, device, direction),
        );
        self.plan_direct_recorders(&graph, config, state, &mut decision);
        let planned_moves = decision.planned.into_iter();
        let (mut moves, copies): (Vec<_>, Vec<_>) =
            planned_moves.partition(|r| r.mode == RouteMode::Move);
        moves.retain(|rule| !forced.iter().any(|route| route.stream == rule.stream));
        moves.extend(&forced);
        let mut copies = self.wanted_copies(&graph, &moves, &copies, state);
        // What plays into a channel is in the mixer already.
        if let Some(desktop) = resolve(
            &graph,
            config,
            state,
            &DeviceRef::Desktop,
            Direction::Playback,
        ) {
            let mixed = self.in_channels(&graph, &moves, config, state);
            copies.retain(|copy| copy.device != desktop || !mixed.contains(&copy.stream));
        }
        // The session manager can only connect a moved stream to ports that no copy has taken, and
        // the links of a move are not to be taken for those of a copy.
        self.undo_copies(&graph, &copies, state, errors);
        self.send_strays_away(&graph, &forced, state);
        self.undo_route_links(&graph, &planned, state, errors);
        self.sync_route_levels(&graph, &planned, state);
        let finished = self.sync_moves(&forced, &moves, config, state, errors)
            && self.make_copies(&copies, state)
            && self.make_route_links(&planned, state);
        self.sync_route_copies(&planned, state);
        self.tell_routes(planned, config, state);
        self.tell_why(decision.why, state);
        finished
    }

    /// What the applications were started by, if a rule wants to know.
    fn families_for(&self, graph: &Graph, is_wanted: bool) -> StreamFamilies {
        let mut families = self.families.lock();
        families.remember(is_wanted);
        match is_wanted {
            true => families.of_streams(graph, std::process::id()),
            false => StreamFamilies::new(),
        }
    }

    /// Says which rules have put the streams where they are, without those that something else has
    /// moved.
    fn tell_why(&self, mut rules: Why, state: &State) {
        let by_process = self.backend.capabilities().moves_whole_process;
        let graph = self.backend.graph();
        let mut others = BTreeMap::new();
        for stream in graph.nodes.values() {
            if stream.stream_direction().is_none() {
                continue;
            }
            let moved = state.moves.get(&self.key_of(stream, by_process));
            let by = moved.and_then(|moved| {
                if moved.route {
                    return Some(MovedBy::Route);
                }
                let by_hand = moved.manual.is_some() || moved.is_overridden(stream);
                by_hand.then_some(MovedBy::Hand)
            });
            others.extend(by.map(|by| (stream.id, by)));
        }
        // Where a move replaces the streams, there is another look at the new ones.
        rules.retain(|id, _| graph.node(*id).is_some() && !others.contains_key(id));
        self.show_why(Reasons { rules, others });
    }

    fn show_why(&self, why: Reasons) {
        let mut shown = self.why.lock();
        if *shown != why {
            *shown = why;
            drop(shown);
            self.events.publish(RouterEvent::WhyChanged);
        }
    }

    /// Reports the rules that cannot work, and drops those of a kind this system does not have.
    fn check_rules(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        rules: &mut Vec<ActiveRule>,
        state: &mut State,
    ) {
        let capabilities = self.backend.capabilities();
        rules.retain(|ActiveRule { rule, .. }| {
            let (possible, key, feature, hint) = match (rule.mode, rule.direction) {
                (RouteMode::Copy, _) => (
                    capabilities.port_links,
                    "copies",
                    "sending an application to several devices",
                    "use a rule that moves it instead",
                ),
                (RouteMode::Move, Direction::Playback) => (
                    capabilities.move_playback,
                    "playback moves",
                    "moving an application to another output",
                    "choose the output in the application, or make the device the default",
                ),
                (RouteMode::Move, Direction::Recording) => (
                    capabilities.move_recording,
                    "recording moves",
                    "moving an application to another microphone",
                    "choose the microphone in the application, or make the device the default",
                ),
            };
            if !possible && !state.failed.contains_key(key) {
                let error = RoutingError::unsupported(feature, hint);
                self.note(&mut state.failed, key, "apply routing rules", error);
            }
            possible
        });
        let rules = rules.iter().map(|active| &active.rule);
        for rule in rules.filter(|r| r.target != DeviceRef::Default) {
            let key = format!("rule {rule:?}");
            if resolve(graph, config, state, &rule.target, rule.direction).is_some() {
                state.failed.remove(&key);
            } else if !state.failed.contains_key(&key)
                && let Some(error) = unresolved(config, state, &rule.target, rule.direction)
            {
                let action = format!("apply the rule {} -> {}", rule.pattern, rule.target);
                self.note(&mut state.failed, &key, &action, error);
            }
        }
    }

    fn key_of(&self, stream: &Node, by_process: bool) -> StreamKey {
        match (stream.app.process_id, stream.stream_direction()) {
            (Some(id), Some(direction)) if by_process => StreamKey::Process {
                id,
                started: process_start(id).unwrap_or(0),
                direction,
            },
            _ => StreamKey::Stream(stream.serial),
        }
    }

    fn streams<'a>(&self, graph: &'a Graph) -> Streams<'a> {
        let by_process = self.backend.capabilities().moves_whole_process;
        let mut streams = Streams::new();
        for node in graph.nodes.values() {
            if node.stream_direction().is_some() {
                let key = self.key_of(node, by_process);
                streams.entry(key).or_default().push(node);
            }
        }
        streams
    }

    /// Moves streams to where the plan or the user wants them. Returns `false` if it had to stop
    /// early. `forced` is the part of the plan that comes before the user's own moves.
    fn sync_moves(
        &self,
        forced: &[PlannedRoute],
        plan: &[PlannedRoute],
        config: &RoutingConfig,
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) -> bool {
        let by_process = self.backend.capabilities().moves_whole_process;
        let graph = self.backend.graph();
        let streams = self.streams(&graph);
        state.moves.retain(|key, _| {
            let runs = match key {
                StreamKey::Stream(_) => false,
                StreamKey::Process { id, started, .. } => process_start(*id) == Some(*started),
            };
            runs || streams.contains_key(key)
        });
        for (key, moved) in &mut state.moves {
            // An application that is silent now cannot try again. It does when it plays.
            let failure = moved.failure.as_ref();
            if failure.is_some_and(|f| !f.blocks() && !is_temporary(&f.error))
                && !streams.contains_key(key)
            {
                moved.failure = None;
                moved.check |= !moved.pending;
            }
        }

        // Where each stream belongs. What the user did comes first, then the rules in their order.
        let mut wanted: Vec<(StreamKey, NodeId)> = Vec::new();
        for route in forced {
            if let Some(stream) = graph.node(route.stream) {
                let key = self.key_of(stream, by_process);
                if !wanted.iter().any(|(known, _)| *known == key) {
                    wanted.push((key, route.device));
                }
            }
        }
        let forced: Vec<StreamKey> = wanted.iter().map(|(key, _)| *key).collect();
        let mut dropped = Vec::new();
        for (key, moved) in &state.moves {
            if !streams.contains_key(key) || forced.contains(key) {
                continue;
            }
            let direction = streams[key][0].stream_direction().unwrap_or_default();
            match &moved.manual {
                Some(device) => match resolve(&graph, config, state, device, direction) {
                    Some(device) => wanted.push((*key, device)),
                    // Until it is created again.
                    None if unresolved(config, state, device, direction).is_none() => {}
                    None => dropped.push(*key),
                },
                None => dropped.push(*key),
            }
        }
        for route in plan {
            let Some(stream) = graph.node(route.stream) else {
                continue;
            };
            let key = self.key_of(stream, by_process);
            let is_manual = state.moves.get(&key).is_some_and(|m| m.manual.is_some());
            let known = wanted.iter().any(|(k, _)| *k == key);
            if !known && (!is_manual || dropped.contains(&key)) {
                wanted.push((key, route.device));
            }
        }
        // No rule asks for these any more.
        dropped.retain(|key| {
            let is_manual = state.moves[key].manual.is_some();
            is_manual || !wanted.iter().any(|(k, _)| k == key)
        });
        for key in dropped {
            let Some(moved) = state.moves.remove(&key) else {
                continue;
            };
            let stream = streams[&key][0];
            if let Err(error) = self.undo_move(&graph, stream, &moved) {
                self.fail(&format!("move {} back", stream.label()), error, errors);
            }
        }

        // Targets are different now.
        let graph = self.backend.graph();
        for (key, device) in wanted {
            let streams = &streams[&key];
            let stream = streams.iter().find_map(|s| graph.node_by_serial(s.serial));
            let (Some(stream), Some(device)) = (stream, graph.node(device)) else {
                continue;
            };
            if self.is_stopping() {
                return false;
            }
            let mut moved = match state.moves.remove(&key) {
                Some(mut known) => {
                    known.route = forced.contains(&key);
                    if self.stays(&graph, streams, stream, device, &mut known) {
                        state.moves.insert(key, known);
                        continue;
                    }
                    known
                }
                None => {
                    // An earlier run or route may have left it on a device that is not for it.
                    let is_stray = self.route_target(&graph, state, stream).is_some();
                    let previous = stream.target.clone().filter(|_| !is_stray);
                    Moved::new(device, previous, None)
                }
            };
            moved.route = forced.contains(&key);
            let in_time = self.move_to(&graph, stream, device, &mut moved);
            // Noted even if it fails, so that it is not tried again and again.
            state.moves.insert(key, moved);
            if !in_time {
                return false;
            }
        }
        true
    }

    /// Whether a stream that was moved before is to be left alone. Otherwise `known` is about the
    /// new `device`.
    fn stays(
        &self,
        graph: &Graph,
        streams: &[&Node],
        stream: &Node,
        device: &Node,
        known: &mut Moved,
    ) -> bool {
        let is_overridden = known.is_overridden(stream);
        let check = std::mem::take(&mut known.check);
        if known.device != device.serial {
            // The same device made anew does not take back what the user moved elsewhere, but
            // another rule applies.
            let stays = is_overridden && graph.node_by_serial(known.device).is_none();
            known.device = device.serial;
            known.name.clone_from(&device.name);
            known.pending = false;
            known.failure = None;
            return stays;
        }
        if known.pending {
            // The system may have agreed to the move before the user refused the permission for it.
            // It still goes there by itself if they change their mind.
            match self.backend.device_problem(device.id) {
                Some(error) => {
                    let earlier = known.failure.as_ref();
                    if earlier.is_none_or(|f| f.error != error || !f.blocks()) {
                        let action = move_action(stream, device);
                        let failure = self.failure(earlier, STREAM_TRIES, &action, error);
                        known.failure = Some(failure);
                    }
                    return true;
                }
                None => known.failure = None,
            }
        }
        if let Some(failure) = &known.failure {
            if is_overridden && stream.target != known.previous {
                known.failure = None;
                return true;
            }
            return failure.blocks();
        }
        let arrived = |s: &&Node| graph.devices_of(s.id).contains(&device.id);
        if known.pending && streams.iter().any(arrived) {
            known.pending = false;
            if known.manual.is_none() {
                self.routed(stream, device, RouteMode::Move);
            }
        }
        !(check && stream.target.is_none())
    }

    /// Moves a stream and keeps the result in `moved`. Returns `false` if the system did not keep
    /// up.
    fn move_to(&self, graph: &Graph, stream: &Node, device: &Node, moved: &mut Moved) -> bool {
        // Being on the device is not enough: a stream without a target follows the default.
        let has_target = stream.target.as_ref().is_some_and(|t| moved.is_target(t));
        let is_there = graph.devices_of(stream.id) == BTreeSet::from([device.id]);
        let result = if has_target && is_there {
            Ok(MoveOutcome::Moved)
        } else {
            self.backend.move_stream(stream.id, Some(device.id))
        };
        moved.pending = result == Ok(MoveOutcome::Pending);
        match result {
            Ok(outcome) => {
                moved.failure = None;
                if outcome == MoveOutcome::Moved && moved.manual.is_none() {
                    self.routed(stream, device, RouteMode::Move);
                }
                true
            }
            Err(_) if self.has_ended(stream) => true,
            Err(error) => {
                let in_time = !is_timeout(&error);
                let action = move_action(stream, device);
                let earlier = moved.failure.take();
                let failure = self.failure(earlier.as_ref(), STREAM_TRIES, &action, error);
                moved.failure = Some(failure);
                in_time
            }
        }
    }

    fn move_by_hand(&self, stream: NodeId, device: Option<&DeviceRef>) -> Result<MoveOutcome> {
        let config = self.config.lock().clone();
        let state = &mut *self.state.lock();
        let graph = self.backend.graph();
        let node = graph
            .node(stream)
            .ok_or_else(|| RoutingError::NotFound(format!("stream {stream}")))?;
        let direction = node.stream_direction().ok_or_else(|| {
            RoutingError::Invalid(format!(
                "{} is not a stream of an application",
                node.label()
            ))
        })?;
        let key = self.key_of(node, self.backend.capabilities().moves_whole_process);
        let Some(device) = device else {
            state.routes.release(&key);
            if let Some(moved) = state.moves.get_mut(&key).filter(|moved| moved.route) {
                // It goes back when the route ends.
                moved.manual = None;
                return Ok(MoveOutcome::Moved);
            }
            return match state.moves.remove(&key) {
                Some(moved) => self.undo_move(&graph, node, &moved),
                None => self.backend.move_stream(stream, None),
            };
        };
        let target = resolve(&graph, &config, state, device, direction)
            .and_then(|id| graph.node(id))
            .ok_or_else(|| {
                let reason = unresolved(&config, state, device, direction);
                reason.unwrap_or_else(|| RoutingError::NotFound(format!("the device {device}")))
            })?;
        // The links of a copy to the same device would be in the way.
        let pair = match direction {
            Direction::Playback => (node.serial, target.serial),
            Direction::Recording => (target.serial, node.serial),
        };
        if let Some(copy) = state.copies.remove(&pair) {
            self.undo_copy(&graph, pair, &copy)?;
        }
        let outcome = self.backend.move_stream(stream, Some(target.id))?;
        let earlier = state.moves.remove(&key);
        let bus = earlier.as_ref().filter(|m| m.route).map(|m| m.device);
        let previous = match earlier {
            Some(moved) => moved.previous,
            None => node.target.clone(),
        };
        if let Some(bus) = bus {
            state.routes.leave(key, bus);
        }
        let mut moved = Moved::new(target, previous, Some(device.clone()));
        moved.pending = outcome == MoveOutcome::Pending;
        state.moves.insert(key, moved);
        Ok(outcome)
    }

    /// The streams that play into a channel or are about to.
    fn in_channels(
        &self,
        graph: &Graph,
        moves: &[PlannedRoute],
        config: &RoutingConfig,
        state: &State,
    ) -> BTreeSet<NodeId> {
        let by_process = self.backend.capabilities().moves_whole_process;
        let channels: BTreeSet<NodeId> = config
            .channels
            .iter()
            .filter_map(|channel| {
                let device = DeviceRef::Channel(channel.id.clone());
                resolve(graph, config, state, &device, Direction::Playback)
            })
            .collect();
        let is_mixed = |stream: &&Node| {
            let known = state.moves.get(&self.key_of(stream, by_process));
            let by_hand = known.filter(|m| m.manual.is_some());
            if let Some(moved) = by_hand.filter(|m| !m.is_overridden(stream)) {
                let device = graph.node_by_serial(moved.device);
                return device.is_some_and(|device| channels.contains(&device.id));
            }
            let is_overridden = known.is_some_and(|m| m.is_overridden(stream));
            let planned = moves.iter().find(|m| m.stream == stream.id);
            if let Some(planned) = planned.filter(|_| !is_overridden) {
                return channels.contains(&planned.device);
            }
            !graph.devices_of(stream.id).is_disjoint(&channels)
        };
        let streams = graph.streams(Direction::Playback);
        streams.filter(is_mixed).map(|stream| stream.id).collect()
    }

    /// The copies the plan asks for, without those to a device that the stream is moved to.
    fn wanted_copies(
        &self,
        graph: &Graph,
        moves: &[PlannedRoute],
        copies: &[PlannedRoute],
        state: &State,
    ) -> Vec<WantedCopy> {
        let by_process = self.backend.capabilities().moves_whole_process;
        let is_moved = |copy: &PlannedRoute| {
            let nodes = (graph.node(copy.stream), graph.node(copy.device));
            let (Some(stream), Some(device)) = nodes else {
                return false;
            };
            let known = state.moves.get(&self.key_of(stream, by_process));
            match known.filter(|m| m.manual.is_some()) {
                Some(moved) => moved.device == device.serial,
                None => moves
                    .iter()
                    .any(|m| m.stream == copy.stream && m.device == copy.device),
            }
        };
        let wanted = copies.iter().filter(|copy| !is_moved(copy));
        wanted
            .map(|copy| {
                let (output, input) = match copy.direction {
                    Direction::Playback => (copy.stream, copy.device),
                    Direction::Recording => (copy.device, copy.stream),
                };
                WantedCopy {
                    output,
                    input,
                    stream: copy.stream,
                    device: copy.device,
                }
            })
            .collect()
    }

    fn undo_copies(
        &self,
        graph: &Graph,
        wanted: &[WantedCopy],
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        let serial = |id| graph.node(id).map(|n| n.serial);
        let wanted: BTreeSet<_> = wanted
            .iter()
            .filter_map(|w| Some((serial(w.output)?, serial(w.input)?)))
            .collect();
        let unwanted = state.copies.keys().filter(|pair| !wanted.contains(pair));
        for pair in unwanted.copied().collect::<Vec<_>>() {
            if let Some(copy) = state.copies.remove(&pair)
                && let Err(error) = self.undo_copy(graph, pair, &copy)
            {
                self.fail("undo a copy of a stream", error, errors);
            }
        }
    }

    /// Links streams to further devices. Returns `false` if it had to stop early.
    fn make_copies(&self, wanted: &[WantedCopy], state: &mut State) -> bool {
        let graph = self.backend.graph();
        for copy in wanted {
            let nodes = [copy.output, copy.input, copy.stream, copy.device];
            let [Some(output), Some(input), Some(stream), Some(device)] =
                nodes.map(|id| graph.node(id))
            else {
                continue;
            };
            if self.is_stopping() {
                return false;
            }
            let pairs = pair_ports(&graph, output.id, input.id);
            let is_linked = |(o, i): &(PortId, PortId)| {
                let mut links = graph.links_between(output.id, input.id);
                links.any(|l| l.output_port == *o && l.input_port == *i)
            };
            let missing: Vec<_> = pairs.iter().filter(|p| !is_linked(p)).copied().collect();
            let key = (output.serial, input.serial);
            // Ports come a moment after their node, and anew when a stream changes its format.
            let is_done = match state.copies.get(&key) {
                Some(known) => match &known.failure {
                    Some(failure) => failure.blocks(),
                    None => known.pairs == pairs,
                },
                None => missing.is_empty(),
            };
            if pairs.is_empty() || is_done {
                continue;
            }
            let earlier = state.copies.remove(&key);
            let is_new = earlier.as_ref().is_none_or(|c| c.failure.is_some());
            let (mut ours, failure) =
                earlier.map_or_else(Default::default, |c| (c.ours, c.failure));
            ours.retain(|pair| pairs.contains(pair) && !missing.contains(pair));
            ours.extend(&missing);
            let result = missing
                .iter()
                .try_for_each(|(o, i)| self.backend.link_ports(*o, *i));
            let mut copy = Copied {
                pairs,
                ours,
                failure: None,
            };
            let mut in_time = true;
            match result {
                Ok(()) if is_new => self.routed(stream, device, RouteMode::Copy),
                Ok(()) => {}
                Err(_) if self.has_ended(stream) => continue,
                Err(error) => {
                    in_time = !is_timeout(&error);
                    let action = format!("link {} to {}", output.label(), input.label());
                    let failure = self.failure(failure.as_ref(), STREAM_TRIES, &action, error);
                    copy.failure = Some(failure);
                }
            }
            state.copies.insert(key, copy);
            if !in_time {
                return false;
            }
        }
        true
    }

    fn routed(&self, stream: &Node, device: &Node, mode: RouteMode) {
        let (app, device) = (stream.label().to_owned(), device.label().to_owned());
        log::info!("{app} -> {device} ({mode:?})");
        self.events
            .publish(RouterEvent::Routed { app, device, mode });
    }

    fn has_ended(&self, stream: &Node) -> bool {
        self.backend.graph().node_by_serial(stream.serial).is_none()
    }

    /// Puts a stream back where it was, unless the user has moved it since.
    fn undo_move(&self, graph: &Graph, stream: &Node, moved: &Moved) -> Result<MoveOutcome> {
        if moved.is_overridden(stream) {
            return Ok(MoveOutcome::Moved);
        }
        let previous = moved.previous.as_deref().and_then(|target| {
            let serial = target.parse().ok();
            let node = serial.and_then(|s| graph.node_by_serial(s));
            node.or_else(|| graph.node_by_name(target))
        });
        self.backend.move_stream(stream.id, previous.map(|n| n.id))
    }

    /// Removes the links that were made for a copy: all that can be, and the first error is returned.
    fn undo_copy(&self, graph: &Graph, pair: (u64, u64), copy: &Copied) -> Result<()> {
        let nodes = (graph.node_by_serial(pair.0), graph.node_by_serial(pair.1));
        let (Some(output), Some(input)) = nodes else {
            return Ok(());
        };
        let (stream, device) = match output.stream_direction() {
            Some(_) => (output, input),
            None => (input, output),
        };
        let target = stream.target.as_ref();
        if target.is_some_and(|t| is_target(t, device.serial, &device.name)) {
            // Someone has moved the stream there meanwhile, and it has no other links.
            return Ok(());
        }
        let mut result = Ok(());
        for link in graph.links_between(output.id, input.id) {
            if copy.ours.contains(&(link.output_port, link.input_port)) {
                let unlinked = self.backend.unlink_ports(link.output_port, link.input_port);
                result = result.and(unlinked);
            }
        }
        result
    }

    /// Undoes everything. The devices are removed by `until`, and what comes before that may take until
    /// `halfway`, which is the deadline of the backend now. Only what was done to devices that are not
    /// the deck's is undone even later: that would outlast this program.
    fn teardown(&self, halfway: Instant, until: Instant) -> Vec<RoutingError> {
        let config = self.config();
        let state = &mut *self.state.lock();
        let mut errors = Vec::new();
        if std::mem::replace(&mut state.closed, true) {
            return errors;
        }
        let graph = self.backend.graph();
        self.show_routes(Seen::default());
        self.show_why(Reasons::default());
        if graph.nodes.is_empty() {
            // The server is gone, and so is everything in it.
            return errors;
        }
        if graph.has_session_manager {
            // Before anything that takes time.
            self.carry_last_mute(&config, state);
        }
        let is_late = || Instant::now() >= halfway;
        // The backend does not wait any more by then, so each of these takes a moment only.
        let last_call = halfway + until.saturating_duration_since(halfway) / 2;
        let is_too_late = || Instant::now() >= last_call;
        let retired = state.retired.iter().map(|r| r.device.serial);
        let own: HashSet<u64> = state
            .devices
            .values()
            .map(|d| d.serial)
            .chain(retired)
            .collect();
        let is_own = |(output, input): &(u64, u64)| own.contains(output) || own.contains(input);
        let (ours, foreign): (Vec<_>, Vec<_>) =
            state.copies.drain().partition(|(pair, _)| is_own(pair));
        for (pair, copy) in foreign {
            if is_too_late() {
                errors.extend(left_behind(&graph, pair));
            } else {
                errors.extend(self.undo_copy(&graph, pair, &copy).err());
            }
        }
        // Those that are left go with the devices.
        for (pair, copy) in ours.into_iter().take_while(|_| !is_late()) {
            errors.extend(self.undo_copy(&graph, pair, &copy).err());
        }
        // Without a session manager nobody would follow these requests. The previous defaults stay
        // on file, and the next run restores them.
        if graph.has_session_manager {
            // First the defaults, so that streams have somewhere to go.
            // The deck's microphone goes with this program, so nobody can be left with it.
            if !config.restore_defaults {
                state.defaults.sink = None;
                state
                    .defaults
                    .source
                    .take_if(|_| !config.takes_microphone());
            }
            for direction in DIRECTIONS {
                // Whenever it was tried last, this is the last time.
                self.forget_restoring(direction, state);
                self.restore_defaults(&[direction], state);
                let failure = state.failed.get(restore_key(direction));
                errors.extend(failure.map(|failure| failure.error.clone()));
            }
            let streams = self.streams(&graph);
            let (ours, foreign): (Vec<_>, Vec<_>) =
                (state.moves.drain()).partition(|(_, moved)| own.contains(&moved.device));
            for (key, moved) in foreign.into_iter().chain(ours) {
                let is_foreign = !own.contains(&moved.device);
                let Some(stream) = streams.get(&key).map(|s| s[0]) else {
                    continue;
                };
                if is_foreign && is_too_late() {
                    errors.extend(left_behind(&graph, (stream.serial, moved.device)));
                    continue;
                }
                if let Err(error) = self.undo_move(&graph, stream, &moved)
                    && !self.has_ended(stream)
                {
                    let timeout = is_timeout(&error);
                    errors.push(error);
                    if !is_foreign && (timeout || is_late()) {
                        // Every further one would take as long.
                        break;
                    }
                }
            }
        }
        self.backend.set_deadline(Some(until));
        // All at once, so that those who still play into them are waited for only once.
        let retired = state.retired.drain(..).map(|r| (None, r.device));
        let ours = state.devices.take().into_iter().rev();
        let (kinds, devices): (Vec<_>, Vec<_>) = retired
            .chain(ours.map(|(kind, device)| (Some(kind), device)))
            .unzip();
        for (kind, result) in kinds.into_iter().zip(self.backend.remove_devices(&devices)) {
            match (result, kind) {
                (Ok(()), Some(kind)) => {
                    self.events.publish(RouterEvent::DeviceRemoved(kind));
                }
                (Ok(()), None) => {}
                (Err(error), _) => errors.push(error),
            }
        }
        state.takeover = Takeover::default();
        self.show_microphone(SystemMicrophone::default());
        errors
    }
}

impl State {
    /// When an echo has lasted long enough to be reported.
    fn echo_at(&self) -> Option<Instant> {
        let at = self
            .echo
            .as_ref()
            .map(|(_, since)| *since + microphone::FOLLOWING);
        at.filter(|at| *at > Instant::now())
    }

    /// When to remove the next retired device. A failure to do so says itself when to try again.
    fn next_removal(&self) -> Option<Instant> {
        let retired = self.retired.iter();
        let waiting = retired.filter(|r| !self.failed.contains_key(&removal_key(&r.device)));
        waiting.map(|r| r.until).min()
    }

    /// What does not work.
    fn failures(&mut self) -> impl Iterator<Item = &mut Failure> {
        let moves = self.moves.values_mut().map(|m| &mut m.failure);
        let copies = self.copies.values_mut().map(|c| &mut c.failure);
        let streams = moves.chain(copies).flatten();
        let routes = self.routes.failures();
        self.failed.values_mut().chain(streams).chain(routes)
    }

    /// Tries everything again that may work now.
    fn start_over(&mut self) {
        self.devices_paused = None;
        let moves = self.moves.values_mut().map(|m| &mut m.failure);
        let copies = self.copies.values_mut().map(|c| &mut c.failure);
        moves.chain(copies).flatten().for_each(Failure::reset);
        self.routes.failures().for_each(Failure::reset);
    }

    /// Everything that does not work, after what failed for good just now.
    fn errors(&mut self, mut errors: Vec<RoutingError>) -> Vec<RoutingError> {
        for failure in self.failures() {
            if !errors.contains(&failure.error) {
                errors.push(failure.error.clone());
            }
        }
        errors
    }
}

#[cfg(test)]
mod tests;
