//! Keeps the audio graph the way the configuration wants it.

use crate::backend::{GraphEvent, RoutingBackend};
use crate::config::{DeckDevice, RoutingConfig};
use crate::device::{VirtualDevice, detect_cables};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeId, PortId, pair_ports};
use crate::ownership::DEFAULT_NAMESPACE;
use crate::rules::{DeviceRef, PlannedRoute, RouteMode, plan_routes};
use deck_core::bus::Bus;
use deck_core::paths::Paths;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Several changes usually come together; this long after the first they are looked at.
const SETTLE: Duration = Duration::from_millis(30);

/// How to run a [`Router`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterOptions {
    /// Starts the internal names of the devices. The same as the namespace of the backend.
    pub namespace: String,
    /// Where to note the previous default devices while they are changed, so that a run after a
    /// crash can restore them.
    pub state_file: Option<PathBuf>,
}

impl Default for RouterOptions {
    fn default() -> Self {
        Self {
            namespace: DEFAULT_NAMESPACE.to_owned(),
            state_file: None,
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
    /// A device of the deck was removed.
    DeviceRemoved(DeckDevice),
    /// Devices of a crashed run were removed.
    Reclaimed(Vec<String>),
    /// A rule was applied to a stream.
    Routed {
        /// The application.
        app: String,
        /// The device it was moved or copied to.
        device: String,
        /// Move or copy.
        mode: RouteMode,
    },
    /// Something failed. It is tried again after the next change of the configuration.
    Failed {
        /// What was attempted.
        action: String,
        /// Why it failed.
        error: RoutingError,
    },
}

/// Creates the deck's devices, applies the rules to streams as they appear, and puts everything
/// back when dropped.
///
/// A worker thread does the work. When the audio server restarts, it creates the devices anew.
///
/// A rule is applied once to each stream. If the user moves the stream elsewhere afterwards, it
/// stays there.
///
/// Session managers on Linux remember the device of an application for its next start. The router
/// takes that back when it moves a stream back, but it cannot for an application that has ended
/// before: that one goes to the same channel next time even if the rule is gone, if the channel
/// exists.
///
/// Calls may wait for a change of the graph that is under way, up to a few seconds, so make them
/// outside of the UI thread; [`set_config`](Self::set_config), [`config`](Self::config) and
/// [`subscribe`](Self::subscribe) return at once.
pub struct Router {
    inner: Arc<Inner>,
    wake: flume::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

struct Inner {
    backend: Arc<dyn RoutingBackend>,
    options: RouterOptions,
    config: Mutex<RoutingConfig>,
    state: Mutex<State>,
    events: Bus<RouterEvent>,
    stop: AtomicBool,
    /// The configuration is new: what failed before may work now.
    retry: AtomicBool,
}

#[derive(Default)]
struct State {
    started: bool,
    closed: bool,
    devices: BTreeMap<DeckDevice, VirtualDevice>,
    /// What failed and is not to be tried over and over.
    failed: BTreeSet<String>,
    /// By the serial of the stream.
    moves: HashMap<u64, Moved>,
    /// The ports linked for a copy, by the serials of the output and input node.
    copies: HashMap<(u64, u64), Vec<(PortId, PortId)>>,
    defaults: SavedDefaults,
}

struct Moved {
    /// Serial of the device it was moved to.
    device: u64,
    /// Its name. Systems without serials name the target of a stream.
    name: String,
    /// The target it had before.
    previous: Option<String>,
    /// Moved by hand, which no rule overrides.
    manual: bool,
}

impl Moved {
    /// A stream that goes to `device` and had the target `previous`.
    fn new(device: &Node, previous: Option<String>, manual: bool) -> Self {
        let mut moved = Self {
            device: device.serial,
            name: device.name.clone(),
            previous: None,
            manual,
        };
        // The session manager remembers targets, so this may be one of an earlier run.
        moved.previous = previous.filter(|target| !moved.is_target(target));
        moved
    }

    /// Whether a [`Node::target`] means the device it was moved to.
    fn is_target(&self, target: &str) -> bool {
        target == self.name || target.parse() == Ok(self.device)
    }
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
        let inner = Arc::new(Inner {
            backend,
            options,
            config: Mutex::new(config),
            state: Mutex::default(),
            events: Bus::new(),
            stop: AtomicBool::new(false),
            retry: AtomicBool::new(false),
        });
        // One pending wake-up is enough.
        let (wake, woken) = flume::bounded(1);
        let _ = wake.try_send(());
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
            wake,
            worker: Some(worker),
        })
    }

    /// The audio system, for volumes, links and the graph.
    pub fn backend(&self) -> &Arc<dyn RoutingBackend> {
        &self.inner.backend
    }

    /// Reports what the router does.
    pub fn subscribe(&self) -> flume::Receiver<RouterEvent> {
        self.inner.events.subscribe()
    }

    /// The configuration in effect.
    pub fn config(&self) -> RoutingConfig {
        self.inner.config.lock().clone()
    }

    /// Changes the configuration. The worker creates and removes devices and applies the rules
    /// accordingly.
    pub fn set_config(&self, config: RoutingConfig) {
        *self.inner.config.lock() = config;
        self.inner.retry.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
    }

    /// Brings the audio graph in line with the configuration now and returns what failed. The
    /// worker does the same after every change.
    pub fn reconcile(&self) -> Vec<RoutingError> {
        self.inner.reconcile()
    }

    /// The virtual devices that exist.
    pub fn devices(&self) -> BTreeMap<DeckDevice, VirtualDevice> {
        self.inner.state.lock().devices.clone()
    }

    /// The node behind a device of the deck, whether virtual or an existing device in its place.
    ///
    /// The mixer records a channel from the monitor of
    /// `resolve(Channel(id), Playback)`, and plays the processed microphone into
    /// `resolve(Microphone, Playback)`.
    pub fn resolve(&self, device: &DeviceRef, direction: Direction) -> Option<Node> {
        let graph = self.inner.backend.graph();
        let config = self.config();
        let state = self.inner.state.lock();
        let id = resolve(&graph, &config, &state, device, direction)?;
        graph.node(id).cloned()
    }

    /// Moves a stream by hand. Rules leave it alone from then on; `None` puts it back where it was
    /// and lets rules apply again.
    pub fn move_stream(&self, stream: NodeId, device: Option<&DeviceRef>) -> Result<()> {
        let config = self.config();
        let mut state = self.inner.state.lock();
        let graph = self.inner.backend.graph();
        let not_found = |what: String| RoutingError::NotFound(what);
        let node = graph
            .node(stream)
            .ok_or_else(|| not_found(format!("stream {stream}")))?;
        let direction = node.stream_direction().ok_or_else(|| {
            RoutingError::Invalid(format!(
                "{} is not a stream of an application",
                node.label()
            ))
        })?;
        let Some(device) = device else {
            let result = match state.moves.remove(&node.serial) {
                Some(moved) => self.inner.undo_move(&graph, node, &moved),
                None => self.inner.backend.move_stream(stream, None),
            };
            let _ = self.wake.try_send(());
            return result;
        };
        let target = resolve(&graph, &config, &state, device, direction)
            .and_then(|id| graph.node(id))
            .ok_or_else(|| not_found(format!("the device {device}")))?;
        self.inner.backend.move_stream(stream, Some(target.id))?;
        let previous = match state.moves.remove(&node.serial) {
            Some(moved) => moved.previous,
            None => node.target.clone(),
        };
        let moved = Moved::new(target, previous, true);
        state.moves.insert(node.serial, moved);
        Ok(())
    }

    /// Puts everything back and returns what failed. Dropping the router does the same and logs
    /// failures.
    pub fn shutdown(mut self) -> Vec<RoutingError> {
        self.close()
    }

    fn close(&mut self) -> Vec<RoutingError> {
        self.inner.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.inner.teardown()
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        for error in self.close() {
            log::warn!("while closing audio routing: {error}");
        }
    }
}

/// Finds the node of a device reference.
fn resolve(
    graph: &Graph,
    config: &RoutingConfig,
    state: &State,
    device: &DeviceRef,
    direction: Direction,
) -> Option<NodeId> {
    let named = |name: &str| graph.device(direction, name).map(|n| n.id);
    let own = |device: &DeckDevice| {
        let device = state.devices.get(device)?;
        graph.node_by_serial(device.serial).map(|n| n.id)
    };
    match (device, direction) {
        (DeviceRef::Default, _) => graph.default_device(direction).map(|n| n.id),
        (DeviceRef::Device(name), _) => named(name),
        (DeviceRef::Channel(id), Direction::Playback) => {
            let channel = config.channels.iter().find(|c| c.id == *id && c.enabled)?;
            match &channel.device {
                Some(name) => named(name),
                None => own(&DeckDevice::Channel(id.clone())),
            }
        }
        (DeviceRef::Stream, Direction::Playback) => match &config.stream_endpoint {
            Some(name) => named(name),
            None => own(&DeckDevice::Stream),
        },
        // Applications record from sources; a sink is not one.
        (DeviceRef::Channel(_) | DeviceRef::Stream, Direction::Recording) => None,
        (DeviceRef::Microphone, _) => {
            let (endpoint, ours) = match direction {
                Direction::Playback => (&config.microphone_sink, DeckDevice::MicrophoneFeed),
                Direction::Recording => (&config.microphone_source, DeckDevice::Microphone),
            };
            if let Some(name) = endpoint {
                return named(name);
            }
            own(&ours).or_else(|| {
                let installed = detect_cables(graph).into_iter().find(|c| c.is_usable())?;
                match direction {
                    Direction::Playback => installed.sink,
                    Direction::Recording => installed.source,
                }
            })
        }
    }
}

impl Inner {
    fn work(&self, woken: &flume::Receiver<()>, graph_events: &flume::Receiver<GraphEvent>) {
        enum Input {
            Woken,
            Graph(GraphEvent),
            Closed,
        }
        loop {
            let input = flume::Selector::new()
                .recv(woken, |r| r.map_or(Input::Closed, |()| Input::Woken))
                .recv(graph_events, |r| r.map_or(Input::Closed, Input::Graph))
                .wait();
            if self.stop.load(Ordering::Acquire) || matches!(input, Input::Closed) {
                return;
            }
            std::thread::sleep(SETTLE);
            let mut lost = matches!(input, Input::Graph(GraphEvent::Disconnected));
            let _ = woken.try_recv();
            for event in graph_events.try_iter() {
                lost |= event == GraphEvent::Disconnected;
            }
            if self.stop.load(Ordering::Acquire) {
                return;
            }
            if lost {
                // Everything went away with the server, and serials start anew.
                let state = &mut *self.state.lock();
                state.devices.clear();
                state.moves.clear();
                state.copies.clear();
                state.failed.clear();
            }
            self.reconcile();
        }
    }

    fn reconcile(&self) -> Vec<RoutingError> {
        let mut state = self.state.lock();
        if self.retry.swap(false, Ordering::AcqRel) {
            state.failed.clear();
        }
        let config = self.config.lock().clone();
        if state.closed || self.backend.graph().nodes.is_empty() {
            return Vec::new();
        }
        let mut errors = Vec::new();
        if !state.started {
            state.started = true;
            self.recover(&mut errors);
        }
        self.sync_devices(&config, &mut state, &mut errors);
        self.sync_defaults(&config, &mut state, &mut errors);
        self.sync_routes(&config, &mut state, &mut errors);
        errors
    }

    fn fail(&self, action: impl Into<String>, error: RoutingError, errors: &mut Vec<RoutingError>) {
        let action = action.into();
        log::warn!("cannot {action}: {error}");
        errors.push(error.clone());
        self.events.publish(RouterEvent::Failed { action, error });
    }

    /// Cleans up after a run that did not end properly.
    fn recover(&self, errors: &mut Vec<RoutingError>) {
        if let Some(file) = &self.options.state_file {
            match deck_core::fs::load_json::<SavedDefaults>(file) {
                Ok(mut saved) => {
                    self.restore_defaults(&mut saved, errors);
                    self.save_defaults(&saved);
                }
                Err(error) if error.is_not_found() => {}
                Err(error) => log::warn!("ignoring the saved default devices: {error}"),
            }
        }
        match self.backend.reclaim_stale() {
            Ok(names) if names.is_empty() => {}
            Ok(names) => drop(self.events.publish(RouterEvent::Reclaimed(names))),
            Err(error) => self.fail("remove devices of an earlier run", error, errors),
        }
    }

    fn sync_devices(
        &self,
        config: &RoutingConfig,
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        let capabilities = self.backend.capabilities();
        let specs = config.device_specs(&self.options.namespace);
        let specs: Vec<_> = specs
            .into_iter()
            .filter(|(_, spec)| match spec.direction {
                Direction::Playback => capabilities.virtual_sinks,
                Direction::Recording => capabilities.virtual_sources,
            })
            .collect();
        let graph = self.backend.graph();
        let unwanted: Vec<_> = state
            .devices
            .iter()
            .filter(|(device, existing)| {
                !specs
                    .iter()
                    .any(|(d, s)| d == *device && *s == existing.spec)
            })
            .map(|(device, _)| device.clone())
            .collect();
        for device in unwanted {
            let Some(existing) = state.devices.remove(&device) else {
                continue;
            };
            match self.backend.remove_device(&existing) {
                Ok(()) => drop(self.events.publish(RouterEvent::DeviceRemoved(device))),
                Err(error) => {
                    self.fail(
                        format!("remove {}", existing.spec.description),
                        error,
                        errors,
                    );
                }
            }
        }
        for (device, spec) in specs {
            let existing = state.devices.get(&device);
            if existing.is_some_and(|d| graph.node_by_serial(d.serial).is_some())
                || state.failed.contains(&spec.name)
            {
                continue;
            }
            match self.backend.create_device(&spec) {
                Ok(created) => {
                    state.devices.insert(device.clone(), created.clone());
                    let event = RouterEvent::DeviceCreated(device, created);
                    self.events.publish(event);
                }
                Err(error) => {
                    state.devices.remove(&device);
                    state.failed.insert(spec.name);
                    self.fail(format!("create {}", spec.description), error, errors);
                }
            }
        }
        let pair = [DeckDevice::MicrophoneFeed, DeckDevice::Microphone];
        let [Some(feed), Some(microphone)] = pair.map(|d| state.devices.get(&d).map(|d| d.node))
        else {
            return;
        };
        if !self.backend.graph().is_linked(feed, microphone)
            && !state.failed.contains("microphone link")
            && let Err(error) = self.backend.link_nodes(feed, microphone)
        {
            state.failed.insert("microphone link".to_owned());
            self.fail("connect the virtual microphone", error, errors);
        }
    }

    fn sync_defaults(
        &self,
        config: &RoutingConfig,
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        for (direction, wanted) in [
            (Direction::Playback, &config.default_sink),
            (Direction::Recording, &config.default_source),
        ] {
            let graph = self.backend.graph();
            let wanted = wanted
                .as_ref()
                .filter(|device| config.enabled && **device != DeviceRef::Default);
            let Some(wanted) = wanted else {
                if state.defaults.slot(direction).is_some() {
                    let mut saved = SavedDefaults::default();
                    *saved.slot(direction) = state.defaults.slot(direction).take();
                    self.restore_defaults(&mut saved, errors);
                    self.save_defaults(&state.defaults);
                }
                continue;
            };
            let node = resolve(&graph, config, state, wanted, direction);
            let Some(node) = node.and_then(|id| graph.node(id)) else {
                continue;
            };
            let key = format!("default {}", node.name);
            let saved = state.defaults.slot(direction).as_ref();
            // Set once: a choice the user makes afterwards stays.
            if saved.is_some_and(|s| s.set == node.name) || state.failed.contains(&key) {
                continue;
            }
            // Without a session manager yet, nobody would act on it.
            if graph.defaults.get(direction).is_none() {
                continue;
            }
            let configured = graph.configured_defaults.get(direction);
            let previous = match saved {
                Some(saved) => saved.previous.clone(),
                None if configured == Some(&node.name) => continue,
                None => configured.map(str::to_owned),
            };
            let set = node.name.clone();
            *state.defaults.slot(direction) = Some(SavedDefault { previous, set });
            // Noted before the change, in case of a crash right after it.
            if config.restore_defaults {
                self.save_defaults(&state.defaults);
            }
            if let Err(error) = self.backend.set_default(direction, Some(&node.name)) {
                state.failed.insert(key);
                self.fail(format!("make {} the default", node.label()), error, errors);
            }
        }
    }

    /// Puts back the defaults that are still the ones the router set, and empties `saved`.
    fn restore_defaults(&self, saved: &mut SavedDefaults, errors: &mut Vec<RoutingError>) {
        for direction in [Direction::Playback, Direction::Recording] {
            let Some(default) = saved.slot(direction).take() else {
                continue;
            };
            let graph = self.backend.graph();
            if graph.configured_defaults.get(direction) != Some(&default.set) {
                log::debug!("{} is no longer the default", default.set);
                continue;
            }
            let previous = default.previous.as_deref();
            if let Err(error) = self.backend.set_default(direction, previous) {
                self.fail("restore the default audio device", error, errors);
            }
        }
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

    fn sync_routes(
        &self,
        config: &RoutingConfig,
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        let graph = self.backend.graph();
        let rules = if config.enabled {
            config.effective_rules()
        } else {
            Vec::new()
        };
        let plan = plan_routes(&graph, &rules, std::process::id(), |device, direction| {
            resolve(&graph, config, state, device, direction)
        });
        let (moves, copies): (Vec<_>, Vec<_>) =
            plan.into_iter().partition(|r| r.mode == RouteMode::Move);
        self.sync_moves(&graph, &moves, state, errors);
        self.sync_copies(&graph, &copies, state, errors);
    }

    fn sync_moves(
        &self,
        graph: &Graph,
        plan: &[PlannedRoute],
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        state
            .moves
            .retain(|serial, _| graph.node_by_serial(*serial).is_some());
        let planned: BTreeSet<u64> = plan
            .iter()
            .filter_map(|r| Some(graph.node(r.stream)?.serial))
            .collect();
        // No rule asks for these any more.
        let undone: Vec<u64> = state
            .moves
            .iter()
            .filter(|(serial, moved)| !moved.manual && !planned.contains(serial))
            .map(|(serial, _)| *serial)
            .collect();
        for serial in undone {
            if let (Some(moved), Some(stream)) =
                (state.moves.remove(&serial), graph.node_by_serial(serial))
                && let Err(error) = self.undo_move(graph, stream, &moved)
            {
                self.fail(format!("move {} back", stream.label()), error, errors);
            }
        }
        for route in plan {
            let nodes = (graph.node(route.stream), graph.node(route.device));
            let (Some(stream), Some(device)) = nodes else {
                continue;
            };
            let known = state.moves.get(&stream.serial);
            if known.is_some_and(|m| m.manual || m.device == device.serial) {
                continue;
            }
            let previous = match known {
                Some(moved) => moved.previous.clone(),
                None => stream.target.clone(),
            };
            // Noted even if it fails, so that it is not tried again and again.
            let moved = Moved::new(device, previous, false);
            state.moves.insert(stream.serial, moved);
            if graph.devices_of(stream.id) == BTreeSet::from([device.id]) {
                continue;
            }
            match self.backend.move_stream(stream.id, Some(device.id)) {
                Ok(()) => self.routed(stream, device, RouteMode::Move),
                Err(_) if self.has_ended(stream) => {}
                Err(error) => {
                    let action = format!("move {} to {}", stream.label(), device.label());
                    self.fail(action, error, errors);
                }
            }
        }
    }

    fn sync_copies(
        &self,
        graph: &Graph,
        plan: &[PlannedRoute],
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        if !plan.is_empty() && !self.backend.capabilities().port_links {
            if state.failed.insert("copies".to_owned()) {
                let error = RoutingError::unsupported(
                    "sending an application to several devices",
                    "use a rule that moves it instead",
                );
                self.fail("copy a stream", error, errors);
            }
            return;
        }
        let mut wanted = Vec::new();
        for route in plan {
            let nodes = (graph.node(route.stream), graph.node(route.device));
            if let (Some(stream), Some(device)) = nodes {
                wanted.push(match route.direction {
                    Direction::Playback => (stream, device, stream, device),
                    Direction::Recording => (device, stream, stream, device),
                });
            }
        }
        let unwanted: Vec<_> = state
            .copies
            .keys()
            .filter(|pair| {
                !wanted
                    .iter()
                    .any(|(o, i, ..)| **pair == (o.serial, i.serial))
            })
            .copied()
            .collect();
        for pair in unwanted {
            state.copies.remove(&pair);
            if let Err(error) = self.undo_copy(graph, pair) {
                self.fail("undo a copy of a stream", error, errors);
            }
        }
        for (output, input, stream, device) in wanted {
            let pairs = pair_ports(graph, output.id, input.id);
            let key = (output.serial, input.serial);
            // Ports come a moment after their node, and anew when a stream changes its format.
            if pairs.is_empty()
                || state.copies.get(&key) == Some(&pairs)
                || (!state.copies.contains_key(&key) && graph.is_linked(output.id, input.id))
            {
                continue;
            }
            let failed_before = state.copies.insert(key, pairs).is_some();
            match self.backend.link_nodes(output.id, input.id) {
                Ok(()) if failed_before => {}
                Ok(()) => self.routed(stream, device, RouteMode::Copy),
                Err(_) if self.has_ended(stream) => {}
                Err(error) => {
                    let action = format!("link {} to {}", output.label(), input.label());
                    self.fail(action, error, errors);
                }
            }
        }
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
    fn undo_move(&self, graph: &Graph, stream: &Node, moved: &Moved) -> Result<()> {
        if stream.target.as_ref().is_some_and(|t| !moved.is_target(t)) {
            return Ok(());
        }
        let previous = moved.previous.as_deref().and_then(|target| {
            let serial = target.parse().ok();
            let node = serial.and_then(|s| graph.node_by_serial(s));
            node.or_else(|| graph.node_by_name(target))
        });
        self.backend.move_stream(stream.id, previous.map(|n| n.id))
    }

    fn undo_copy(&self, graph: &Graph, pair: (u64, u64)) -> Result<()> {
        let nodes = (graph.node_by_serial(pair.0), graph.node_by_serial(pair.1));
        match nodes {
            (Some(output), Some(input)) => self.backend.unlink_nodes(output.id, input.id),
            _ => Ok(()),
        }
    }

    fn teardown(&self) -> Vec<RoutingError> {
        let restore = self.config.lock().restore_defaults;
        let state = &mut *self.state.lock();
        let mut errors = Vec::new();
        if std::mem::replace(&mut state.closed, true) {
            return errors;
        }
        let graph = self.backend.graph();
        if graph.nodes.is_empty() {
            // The server is gone, and so is everything in it.
            return errors;
        }
        for (pair, _) in state.copies.drain() {
            errors.extend(self.undo_copy(&graph, pair).err());
        }
        // First the defaults, so that streams have somewhere to go.
        if restore {
            let mut saved = std::mem::take(&mut state.defaults);
            self.restore_defaults(&mut saved, &mut errors);
            self.save_defaults(&saved);
        }
        for (serial, moved) in state.moves.drain() {
            if let Some(stream) = graph.node_by_serial(serial)
                && let Err(error) = self.undo_move(&graph, stream, &moved)
                && !self.has_ended(stream)
            {
                errors.push(error);
            }
        }
        while let Some((device, existing)) = state.devices.pop_last() {
            match self.backend.remove_device(&existing) {
                Ok(()) => drop(self.events.publish(RouterEvent::DeviceRemoved(device))),
                Err(error) => errors.push(error),
            }
        }
        errors
    }
}

#[cfg(test)]
mod tests;
