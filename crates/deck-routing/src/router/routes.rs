//! Carries out the routes: links, moves and levels, and how each of them is doing.

use super::failure::{Failure, is_temporary, is_timeout};
use super::resolve::{device_key, own_node, resolve, spare_cables, unresolved};
use super::{Inner, RouterEvent, STREAM_TRIES, State, StreamKey, is_target};
use crate::config::{DeckDevice, RoutingConfig, is_route_name};
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Link, Node, NodeId, PortId};
use crate::route::{
    APP_MICROPHONE, AudioRoute, CarryEffects, CarryJob, Need, Planned, RouteState, RouteStatus,
    Stop, World, plan,
};
use crate::rules::{PlannedRoute, is_routable};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// A link that is gone sooner than this was removed by somebody who does not want it.
const SHORT: Duration = Duration::from_secs(3);

/// What was done for the routes.
#[derive(Default)]
pub(super) struct Work {
    links: BTreeMap<(PortId, PortId), Made>,
    /// The streams that had the title a route asks for, by the id and the title.
    adopted: BTreeMap<(String, String), BTreeSet<u64>>,
    /// Streams that were moved away from where a route had put them, and the serial of that device.
    overridden: HashMap<StreamKey, u64>,
    /// The serial of each bus with the level and mute it was given.
    levels: BTreeMap<(String, NodeId), (u64, f32, bool)>,
    copies: BTreeMap<String, (NodeId, Vec<NodeId>)>,
    /// How often each stream was sent away from the device of a route, by the serial of that.
    sent_away: HashMap<(StreamKey, u64), u32>,
}

/// A link that was made.
struct Made {
    at: Instant,
    /// How often in a row it was gone soon.
    lost: u32,
    failure: Option<Failure>,
}

/// The routes as others see them.
#[derive(Default)]
pub(super) struct Seen {
    pub statuses: BTreeMap<String, RouteStatus>,
    pub jobs: Vec<CarryJob>,
}

impl Work {
    pub fn failures(&mut self) -> impl Iterator<Item = &mut Failure> {
        self.links
            .values_mut()
            .filter_map(|made| made.failure.as_mut())
    }

    /// A stream is where the user wants it, and no route takes it until the route is made anew.
    pub fn leave(&mut self, key: StreamKey, device: u64) {
        self.overridden.insert(key, device);
    }

    /// Routes may take the stream again.
    pub fn release(&mut self, key: &StreamKey) {
        self.overridden.remove(key);
    }
}

impl Inner {
    /// What the routes need in this graph.
    pub(super) fn plan_audio_routes(
        &self,
        graph: &Graph,
        config: &RoutingConfig,
        state: &State,
        is_trial: bool,
    ) -> Vec<Planned> {
        let capabilities = self.backend.capabilities();
        let own_process = std::process::id();
        let work = &state.routes;
        let is_ours = |link: &Link| {
            if work
                .links
                .contains_key(&(link.output_port, link.input_port))
            {
                return true;
            }
            // That of a stream which was moved there.
            let is_bus = |node: &Node| node.owner.is_some() && is_route_name(&node.name);
            graph.node(link.input_node).is_some_and(is_bus)
                && graph
                    .node(link.output_node)
                    .is_some_and(|node| is_routable(node, own_process))
        };
        let by_process = capabilities.moves_whole_process;
        // At the wrong volume the way through them is not better than none.
        let has_level = |id: &String| {
            let device = state.devices.get(&DeckDevice::RouteEffects(id.clone()));
            let bus = device.and_then(|device| own_node(graph, device));
            bus.is_some_and(|bus| work.levels.contains_key(&(id.clone(), bus.id)))
        };
        let mut effects_ready = self.effects_ready.lock().clone();
        effects_ready.retain(has_level);
        let world = World {
            graph,
            config,
            capabilities: &capabilities,
            is_trial,
            own_process,
            adopted: &work.adopted,
            is_ours: &is_ours,
            is_overridden: &|stream| {
                work.overridden
                    .contains_key(&self.key_of(stream, by_process))
            },
            inherited: self.inherited_node(graph, config, state),
            effects_ready: &effects_ready,
            node_of: &|device| Some(own_node(graph, state.devices.get(device)?)?.id),
            problem_of: &|device| {
                // Without the silence there is no bus either.
                let mut keys = [device_key(device), device_key(&DeckDevice::Silence)].into_iter();
                keys.find_map(|key| Some(state.failed.get(&key)?.error.clone()))
            },
            resolve: &|device, direction| resolve(graph, config, state, device, direction),
            unresolved: &|device, direction| unresolved(config, state, device, direction),
            cables: spare_cables(graph, config),
        };
        plan(&world)
    }

    /// Forgets that the way through the effects works for a route that has none now: when it gets one again,
    /// that takes a moment.
    pub(super) fn forget_effects(&self, planned: &[Planned]) {
        let is_detour = |job: &CarryJob| job.effects == CarryEffects::Detour;
        let detours = needs(planned).filter(|(_, need)| need.jobs.iter().any(is_detour));
        let ids: BTreeSet<&str> = detours.map(|(id, _)| id).collect();
        (self.effects_ready.lock()).retain(|id| ids.contains(id.as_str()));
    }

    /// Notes which streams belong to a route by their title, and which the user has taken away.
    pub(super) fn follow_streams(&self, graph: &Graph, config: &RoutingConfig, state: &mut State) {
        use crate::route::RouteSource;
        let State { routes, moves, .. } = state;
        let mut adopted = std::mem::take(&mut routes.adopted);
        for route in config.routes.iter().filter(|route| route.enabled) {
            let RouteSource::App {
                app,
                title: Some(title),
            } = &route.source
            else {
                continue;
            };
            let key = (route.id.clone(), title.clone());
            let mut known = adopted.remove(&key).unwrap_or_default();
            known.retain(|serial| graph.node_by_serial(*serial).is_some());
            let streams = graph.streams(Direction::Playback);
            let named = streams.filter(|s| s.media_name == *title && app.matches(s));
            known.extend(named.map(|stream| stream.serial));
            routes.adopted.insert(key, known);
        }

        let by_process = self.backend.capabilities().moves_whole_process;
        let streams = self.streams(graph);
        for (key, moved) in moves.iter().filter(|(_, moved)| moved.route) {
            let is_settled = moved.failure.is_none() && !moved.pending;
            let stream = streams.get(key).map(|streams| streams[0]);
            if is_settled && stream.is_some_and(|stream| moved.is_overridden(stream)) {
                routes.overridden.insert(*key, moved.device);
            }
        }
        routes.overridden.retain(|key, device| {
            (by_process || streams.contains_key(key)) && graph.node_by_serial(*device).is_some()
        });
    }

    /// Whether this is the bus of a route, or the microphone that one makes for an application: a
    /// device that nobody chooses.
    fn is_of_route(&self, graph: &Graph, state: &State, serial: u64) -> bool {
        let mut devices = state.devices.iter();
        devices.any(|(kind, device)| {
            let is_private = match kind {
                DeckDevice::Route(_) | DeckDevice::RouteEffects(_) => true,
                DeckDevice::RouteMicrophone(name) => name.starts_with(APP_MICROPHONE),
                _ => false,
            };
            is_private && device.serial == serial && own_node(graph, device).is_some()
        })
    }

    /// The device of a route that a stream has as its target, by its serial.
    pub(super) fn route_target(&self, graph: &Graph, state: &State, stream: &Node) -> Option<u64> {
        let target = stream.target.as_ref()?;
        let mut nodes = graph.nodes.values();
        let device = nodes.find(|node| is_target(target, node.serial, &node.name))?;
        self.is_of_route(graph, state, device.serial)
            .then_some(device.serial)
    }

    /// Sends streams away from the devices of routes that do not want them there.
    ///
    /// The session manager remembers where an application played and puts it there again when it
    /// starts. That may be the bus of a route which has been changed in the meantime: the
    /// application would be silent where the user expects it, or be heard where it should not.
    pub(super) fn send_strays_away(
        &self,
        graph: &Graph,
        wanted: &[PlannedRoute],
        state: &mut State,
    ) {
        let by_process = self.backend.capabilities().moves_whole_process;
        let streams = graph.nodes.values();
        for stream in streams.filter(|node| node.stream_direction().is_some()) {
            let Some(device) = self.route_target(graph, state, stream) else {
                continue;
            };
            let key = self.key_of(stream, by_process);
            let mut wanted = wanted.iter();
            // What the router has moved itself, it also puts back.
            if state.moves.contains_key(&key) || wanted.any(|step| step.stream == stream.id) {
                continue;
            }
            let tries = match state.routes.sent_away.entry((key, device)) {
                Entry::Occupied(known) if *known.get() >= STREAM_TRIES => continue,
                known => known.or_default(),
            };
            *tries += 1;
            log::info!("{} does not belong to an audio route", stream.label());
            if let Err(error) = self.backend.move_stream(stream.id, None)
                && !self.has_ended(stream)
            {
                log::warn!("cannot take {} off an audio route: {error}", stream.label());
            }
        }
        let is_there = |serial| graph.node_by_serial(serial).is_some();
        (state.routes.sent_away).retain(|(_, device), _| is_there(*device));
    }

    /// Removes the links that no route needs any more.
    pub(super) fn undo_route_links(
        &self,
        graph: &Graph,
        planned: &[Planned],
        state: &mut State,
        errors: &mut Vec<RoutingError>,
    ) {
        let wanted: BTreeSet<(PortId, PortId)> = needs(planned)
            .flat_map(|(_, need)| need.links.iter().copied())
            .collect();
        let links = &mut state.routes.links;
        let unwanted: Vec<_> = links
            .keys()
            .filter(|pair| !wanted.contains(pair))
            .copied()
            .collect();
        for pair in unwanted {
            links.remove(&pair);
            if has_link(graph, pair)
                && let Err(error) = self.backend.unlink_ports(pair.0, pair.1)
            {
                self.fail("end an audio route", error, errors);
            }
        }
    }

    /// Sets the volumes. Before the links, so that nothing is heard too loud.
    pub(super) fn sync_route_levels(&self, graph: &Graph, planned: &[Planned], state: &mut State) {
        let State { routes, failed, .. } = state;
        let wanted = needs(planned).flat_map(|(id, need)| {
            let levels = need.levels.iter();
            levels.map(move |level| (id, *level))
        });
        let wanted: Vec<(&str, (NodeId, f32, bool))> = wanted.collect();
        (routes.levels).retain(|(id, bus), _| {
            let mut wanted = wanted.iter();
            wanted.any(|(other, (node, ..))| other == id && node == bus)
        });
        for (id, (bus, level, muted)) in wanted {
            let Some(bus) = graph.node(bus) else {
                continue;
            };
            let place = (id.to_owned(), bus.id);
            let known = routes.levels.get(&place);
            let same = known.filter(|(serial, ..)| *serial == bus.serial);
            let key = level_key(id, bus.id);
            if same == Some(&(bus.serial, level, muted))
                || failed.get(&key).is_some_and(Failure::blocks)
            {
                continue;
            }
            let is_level = same.is_some_and(|(_, known, _)| *known == level);
            let is_muted = same.is_some_and(|(.., known)| *known == muted);
            let set = || -> Result<()> {
                if !is_muted && muted {
                    self.backend.set_mute(bus.id, true)?;
                }
                if !is_level {
                    let highest = self.backend.capabilities().max_device_level;
                    self.backend.set_volume(bus.id, level.min(highest))?;
                }
                if !is_muted && !muted {
                    self.backend.set_mute(bus.id, false)?;
                }
                Ok(())
            };
            match set() {
                Ok(()) => {
                    failed.remove(&key);
                    let level = (bus.serial, level, muted);
                    routes.levels.insert(place, level);
                }
                Err(error) => {
                    let action = format!("set the volume of {}", bus.label());
                    self.note(failed, &key, &action, error);
                }
            }
        }
    }

    /// Makes the links. Returns `false` if it had to stop early.
    pub(super) fn make_route_links(&self, planned: &[Planned], state: &mut State) -> bool {
        let graph = self.backend.graph();
        for (id, need) in needs(planned) {
            // At the wrong volume it is better not heard at all.
            let is_set = |(bus, ..): &(NodeId, f32, bool)| {
                let place = (id.to_owned(), *bus);
                state.routes.levels.contains_key(&place)
            };
            let mut levels = need.levels.iter().filter(|(bus, ..)| need.is_heard(*bus));
            if !levels.all(is_set) {
                continue;
            }
            for pair in &need.links {
                let known = state.routes.links.get(pair);
                let is_blocked =
                    known.is_some_and(|made| made.failure.as_ref().is_some_and(Failure::blocks));
                if has_link(&graph, *pair) {
                    if let Some(made) = state.routes.links.get_mut(pair) {
                        made.failure = None;
                    }
                    continue;
                }
                let ports = (graph.ports.get(&pair.0), graph.ports.get(&pair.1));
                let (Some(output), Some(input)) = ports else {
                    continue;
                };
                if is_blocked {
                    continue;
                }
                if self.is_stopping() {
                    return false;
                }
                let label = |node| graph.node(node).map_or("a device", Node::label);
                let action = format!("link {} to {}", label(output.node), label(input.node));
                let earlier = state.routes.links.remove(pair);
                let was_short = earlier
                    .as_ref()
                    .is_some_and(|made| made.at.elapsed() < SHORT);
                let lost = match &earlier {
                    Some(made) if made.failure.is_none() && was_short => made.lost + 1,
                    Some(made) if made.failure.is_some() => made.lost,
                    _ => 0,
                };
                let failure = earlier.and_then(|made| made.failure);
                let result = match lost >= STREAM_TRIES && failure.is_none() {
                    true => Err(RoutingError::NotApplied(
                        "another program keeps removing the connection".to_owned(),
                    )),
                    false => self.backend.link_ports(pair.0, pair.1),
                };
                let is_late = result.as_ref().is_err_and(is_timeout);
                let failure = match result {
                    Ok(()) => None,
                    // It ended meanwhile.
                    Err(RoutingError::NotFound(_)) => continue,
                    Err(error) => Some(self.failure(failure.as_ref(), u32::MAX, &action, error)),
                };
                let made = Made {
                    at: Instant::now(),
                    lost,
                    failure,
                };
                state.routes.links.insert(*pair, made);
                if is_late && lost < STREAM_TRIES {
                    return false;
                }
            }
        }
        true
    }

    /// Lets the outputs of routes copy what applications play (macOS).
    pub(super) fn sync_route_copies(&self, planned: &[Planned], state: &mut State) {
        let State { routes, failed, .. } = state;
        let ids: BTreeSet<&str> = needs(planned).map(|(id, _)| id).collect();
        routes.copies.retain(|id, _| ids.contains(id.as_str()));
        for (id, need) in needs(planned) {
            let (Some(bus), Some(copies)) = (need.bus, &need.copies) else {
                continue;
            };
            let wanted = (bus, copies.clone());
            let key = format!("route copies {id}");
            if routes.copies.get(id) == Some(&wanted) {
                continue;
            }
            match self.backend.copy_streams(bus, copies) {
                Ok(()) => {
                    failed.remove(&key);
                    routes.copies.insert(id.to_owned(), wanted);
                }
                Err(error) => {
                    if failed.get(&key).is_none_or(|known| known.error != error) {
                        self.note(failed, &key, "record an application for a route", error);
                    }
                }
            }
        }
    }

    /// Says how the routes are doing.
    pub(super) fn tell_routes(
        &self,
        planned: Vec<Planned>,
        config: &RoutingConfig,
        state: &mut State,
    ) {
        let graph = self.backend.graph();
        let mut seen = Seen::default();
        let mut wrong = BTreeSet::new();
        for Planned { id, need } in planned {
            let mut status = RouteStatus::default();
            match need {
                Ok(need) => {
                    status.state = self.route_state(&graph, &id, &need, state);
                    status.warning = need.warning;
                    status.microphone = need.microphone;
                    status.cables = need.cables;
                    let is_metered = self.backend.capabilities().port_links;
                    let bus = need.last.filter(|_| is_metered);
                    status.bus = bus.and_then(|bus| Some(graph.node(bus)?.name.clone()));
                    seen.jobs.extend(need.jobs);
                }
                Err(Stop::Off) => {}
                Err(Stop::Waiting(what)) => status.state = RouteState::Waiting(what),
                Err(Stop::Failed(error)) => {
                    // A device that cannot be made is reported already.
                    let is_known = is_temporary(&error)
                        || state
                            .failed
                            .iter()
                            .any(|(key, f)| f.error == error && !key.starts_with(ROUTE));
                    if !is_known {
                        let key = format!("{ROUTE}{id}");
                        if state.failed.get(&key).is_none_or(|f| f.error != error) {
                            let route = config.routes.iter().find(|route| route.id == id);
                            let title = route.map_or_else(String::new, |r| r.title(config));
                            let action = format!("make the audio route “{title}”");
                            self.note(&mut state.failed, &key, &action, error.clone());
                        }
                        wrong.insert(key);
                    }
                    status.state = RouteState::Failed(error);
                }
            }
            seen.statuses.insert(id, status);
        }
        state
            .failed
            .retain(|key, _| !key.starts_with(ROUTE) || wrong.contains(key));
        self.show_routes(seen);
    }

    pub(super) fn show_routes(&self, seen: Seen) {
        let mut current = self.seen.lock();
        if current.statuses != seen.statuses || current.jobs != seen.jobs {
            *current = seen;
            drop(current);
            self.events.publish(RouterEvent::RoutesChanged);
        }
    }

    /// Without an audio system there are no routes.
    pub(super) fn suspend_routes(&self, config: &RoutingConfig) {
        let status = |route: &AudioRoute| {
            let state = match route.enabled && config.enabled {
                true => RouteState::Waiting("the audio system".to_owned()),
                false => RouteState::Off,
            };
            let status = RouteStatus {
                state,
                ..RouteStatus::default()
            };
            (route.id.clone(), status)
        };
        self.show_routes(Seen {
            statuses: config.routes.iter().map(status).collect(),
            jobs: Vec::new(),
        });
    }

    fn route_state(&self, graph: &Graph, id: &str, need: &Need, state: &State) -> RouteState {
        let by_process = self.backend.capabilities().moves_whole_process;
        let moved = |step: &PlannedRoute| {
            let stream = graph.node(step.stream)?;
            state.moves.get(&self.key_of(stream, by_process))
        };
        let of_moves = need.moves.iter().filter_map(moved);
        let of_moves = of_moves.filter_map(|moved| moved.failure.as_ref());
        let links = need
            .links
            .iter()
            .filter_map(|pair| state.routes.links.get(pair));
        let of_links = links.filter_map(|made| made.failure.as_ref());
        let levels = need.levels.iter().filter(|(bus, ..)| need.is_heard(*bus));
        let levels = levels.map(|(bus, ..)| level_key(id, *bus));
        let own: Vec<_> = levels.chain([format!("route copies {id}")]).collect();
        let own = own.iter().filter_map(|key| state.failed.get(key));
        if let Some(failure) = of_moves.chain(of_links).chain(own).next() {
            return RouteState::Failed(failure.error.clone());
        }
        if let Some(problem) = need.bus.and_then(|bus| self.backend.device_problem(bus)) {
            return RouteState::Failed(problem);
        }
        let label = |node: &NodeId| graph.node(*node).map_or("a device", Node::label).to_owned();
        let is_pending = |step: &&PlannedRoute| moved(step).is_none_or(|moved| moved.pending);
        if !self.backend.capabilities().port_links {
            let mut pending = need.moves.iter().filter(is_pending);
            return match pending.next() {
                Some(step) => RouteState::Waiting(format!("{} to start", label(&step.stream))),
                None => RouteState::Active,
            };
        }
        let Some(bus) = need.bus else {
            return RouteState::Waiting("its audio device".to_owned());
        };
        let is_heard = |from, to| graph.links_between(from, to).next().is_some();
        // Nothing arrives if no source is connected, or no destination.
        let mut sources = need.sources.iter();
        let is_carried = (need.jobs.iter()).any(|job| job.effects != CarryEffects::Detour);
        if !is_carried && !sources.clone().any(|source| is_heard(*source, bus)) {
            let what = sources.next().map_or_else(String::new, label);
            return RouteState::Waiting(format!("{what} to play"));
        }
        let last = need.last.unwrap_or(bus);
        let mut hears = need.destinations.iter();
        let is_moved = |stream: NodeId| {
            let mut steps = need.moves.iter().filter(|step| step.stream == stream);
            steps.any(|step| is_heard(last, step.device) && is_heard(step.device, stream))
        };
        if !hears
            .clone()
            .any(|node| is_heard(last, *node) || is_moved(*node))
        {
            let what = hears.next().map_or_else(String::new, label);
            return RouteState::Waiting(format!("{what} to record"));
        }
        RouteState::Active
    }

    /// See [`Router::check_route`](super::Router::check_route).
    pub(super) fn try_route(&self, route: &AudioRoute) -> Result<RouteStatus> {
        let mut config = self.config.lock().clone();
        config.routes.retain(|other| other.id != route.id);
        let mut route = route.clone();
        route.enabled = true;
        route.check(&config.routes)?;
        config.routes.push(route);
        // What is wrong with it is wrong as well while everything is off.
        config.enabled = true;
        let state = self.state.lock();
        let graph = self.backend.graph();
        let planned = self.plan_audio_routes(&graph, &config, &state, true).pop();
        let mut status = RouteStatus::default();
        match planned.map(|planned| planned.need) {
            Some(Ok(need)) => {
                status.state = RouteState::Active;
                status.warning = need.warning;
                status.microphone = need.microphone;
                status.cables = need.cables;
            }
            Some(Err(Stop::Failed(error))) => return Err(error),
            Some(Err(Stop::Waiting(what))) => status.state = RouteState::Waiting(what),
            Some(Err(Stop::Off)) | None => {}
        }
        Ok(status)
    }
}

/// Starts the names of failures that are about a route as a whole.
const ROUTE: &str = "route: ";

fn level_key(id: &str, bus: NodeId) -> String {
    format!("route level {id} {bus}")
}

fn needs(planned: &[Planned]) -> impl Iterator<Item = (&str, &Need)> {
    let needs = planned.iter();
    needs.filter_map(|planned| Some((planned.id.as_str(), planned.need.as_ref().ok()?)))
}

fn has_link(graph: &Graph, pair: (PortId, PortId)) -> bool {
    let mut links = graph.links.iter();
    links.any(|link| (link.output_port, link.input_port) == pair)
}

/// The moves that the routes need.
pub(super) fn route_moves(planned: &[Planned]) -> Vec<PlannedRoute> {
    needs(planned)
        .flat_map(|(_, need)| need.moves.iter().copied())
        .collect()
}

/// Whether the backend can make this device of a route.
pub(super) fn has_device(
    device: &DeckDevice,
    config: &RoutingConfig,
    capabilities: &crate::Capabilities,
) -> bool {
    use crate::route::RouteSource;
    match device {
        DeckDevice::Route(id) if !capabilities.port_links => {
            let mut routes = config.routes.iter();
            let of_app = |route: &AudioRoute| matches!(route.source, RouteSource::App { .. });
            capabilities.private_sinks
                && capabilities.virtual_sinks
                && routes.any(|route| route.id == *id && of_app(route))
        }
        DeckDevice::Silence | DeckDevice::RouteEffects(_) | DeckDevice::RouteMicrophone(_) => {
            capabilities.port_links
        }
        _ => true,
    }
}
