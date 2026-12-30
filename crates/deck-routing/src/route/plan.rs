//! What each route needs in a graph, without changing anything.

use super::{
    APP_MICROPHONE, AppRef, AudioRoute, CarryEffects, CarryInput, CarryJob, DeckSound, MixerEnd,
    RouteDestination, RouteDevice, RouteMaster, RouteSource, devices, own_sound,
};
use crate::config::{DeckDevice, MissingCables, RoutingConfig};
use crate::device::{Capabilities, VirtualCable};
use crate::error::RoutingError;
use crate::graph::{Direction, Graph, Link, Node, NodeClass, NodeId, Port, PortDirection, PortId};
use crate::rules::{DeviceRef, PlannedRoute, RouteMode, is_routable};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The volume at which two equal sounds together are as loud as one of them: the cube root of a half,
/// as volumes are cubic.
const HALF: f32 = 0.793_700_5;

/// The graph, and what the router knows about it.
pub(crate) struct World<'a> {
    pub graph: &'a Graph,
    pub config: &'a RoutingConfig,
    pub capabilities: &'a Capabilities,
    /// Only find out what would be wrong. The devices of a route do not have to exist.
    pub is_trial: bool,
    pub own_process: u32,
    /// The streams that belong to a route by a title they had, by its id and that title.
    pub adopted: &'a BTreeMap<(String, String), BTreeSet<u64>>,
    /// Whether a link was made for a route.
    pub is_ours: &'a dyn Fn(&Link) -> bool,
    /// Whether somebody else has moved this stream away from where the router put it.
    pub is_overridden: &'a dyn Fn(&Node) -> bool,
    /// The microphone that the deck's stands for while that is the default input of the system.
    /// `Some(None)` if there is none now. The default microphone of a route is this one: with the
    /// deck's own, the user would be heard with everything that the mixer plays into it.
    pub inherited: Option<Option<NodeId>>,
    /// The routes whose way through the effects works.
    pub effects_ready: &'a BTreeSet<String>,
    /// The node of a virtual device of the deck.
    pub node_of: &'a dyn Fn(&DeckDevice) -> Option<NodeId>,
    /// Why a virtual device of the deck is missing.
    pub problem_of: &'a dyn Fn(&DeckDevice) -> Option<RoutingError>,
    /// The node that a device of the deck stands for.
    pub resolve: &'a dyn Fn(&DeviceRef, Direction) -> Option<NodeId>,
    /// Why there is none; `None` if that is a matter of time.
    pub unresolved: &'a dyn Fn(&DeviceRef, Direction) -> Option<RoutingError>,
    /// Installed virtual cables that nothing else needs.
    pub cables: Vec<VirtualCable>,
}

/// Why a route does nothing now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stop {
    Off,
    /// For what.
    Waiting(String),
    Failed(RoutingError),
}

impl From<RoutingError> for Stop {
    fn from(error: RoutingError) -> Self {
        Self::Failed(error)
    }
}

/// What a route needs.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Need {
    /// Its bus, where it has one.
    pub bus: Option<NodeId>,
    /// What the destinations hear: the bus, or the one behind the effects.
    pub last: Option<NodeId>,
    /// The streams or the device it hears, unless they come by a job.
    pub sources: Vec<NodeId>,
    /// The streams or the device that hear it.
    pub destinations: Vec<NodeId>,
    pub links: Vec<(PortId, PortId)>,
    pub moves: Vec<PlannedRoute>,
    /// The streams that its private output copies (macOS).
    pub copies: Option<Vec<NodeId>>,
    /// The level and mute of each bus.
    pub levels: Vec<(NodeId, f32, bool)>,
    pub jobs: Vec<CarryJob>,
    pub warning: Option<String>,
    /// What applications call the virtual microphone it plays into.
    pub microphone: Option<String>,
    /// The outputs of the installed cables that it takes.
    pub cables: Vec<NodeId>,
}

impl Need {
    /// Whether the destinations hear what is in this bus.
    pub fn is_heard(&self, bus: NodeId) -> bool {
        self.bus == Some(bus) || self.last == Some(bus)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Planned {
    pub id: String,
    pub need: Result<Need, Stop>,
}

/// A place that sound passes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Node(NodeId),
    /// What a device records that plays as well.
    Input(NodeId),
    /// A mix or another sound of the deck.
    Sound(DeckSound),
}

/// The place of what a device records. For one that also plays, that is another sound.
fn recorded(graph: &Graph, device: NodeId) -> Place {
    match graph.node(device).map(|node| &node.class) {
        Some(NodeClass::Duplex) => Place::Input(device),
        _ => Place::Node(device),
    }
}

/// Which place is heard where.
struct Ways {
    next: BTreeMap<Place, BTreeSet<Place>>,
    /// The routes that make a way which would not be there without them, by what to call them.
    routes: BTreeMap<(Place, Place), String>,
}

impl Ways {
    fn new(world: &World<'_>) -> Self {
        let mut ways = Self {
            next: BTreeMap::new(),
            routes: BTreeMap::new(),
        };
        let graph = world.graph;
        for link in graph.links.iter().filter(|link| !(world.is_ours)(link)) {
            let is_monitor = graph
                .ports
                .get(&link.output_port)
                .is_some_and(|p| p.is_monitor);
            let from = match is_monitor {
                true => Place::Node(link.output_node),
                false => recorded(graph, link.output_node),
            };
            ways.add(from, Place::Node(link.input_node));
        }
        for node in graph.nodes.values() {
            let Some(device) = node.attached_to else {
                continue;
            };
            match node.stream_direction() {
                Some(Direction::Playback) => ways.add(Place::Node(node.id), Place::Node(device)),
                Some(Direction::Recording) => {
                    ways.add(recorded(graph, device), Place::Node(node.id))
                }
                None => {}
            }
        }
        // The two ends of a filter or a loopback.
        let ends = |is_end: fn(&Node) -> bool| {
            let ends = graph.nodes.values().filter(move |node| is_end(node));
            ends.filter_map(|node| Some((node.link_group.as_ref()?, node.id)))
        };
        let is_in =
            |node: &Node| matches!(node.class, NodeClass::Sink | NodeClass::RecordingStream);
        let is_out =
            |node: &Node| matches!(node.class, NodeClass::Source | NodeClass::PlaybackStream);
        for (group, input) in ends(is_in) {
            for (_, output) in ends(is_out).filter(|(other, _)| *other == group) {
                ways.add(Place::Node(input), Place::Node(output));
            }
        }
        for cable in world.config.cables(graph) {
            if let (Some(sink), Some(source)) = (cable.sink, cable.source) {
                ways.add(Place::Node(sink), recorded(graph, source));
            }
        }
        let places = |end: &MixerEnd| -> Vec<Place> {
            match end {
                MixerEnd::Sound(sound) => vec![Place::Sound(sound.clone())],
                MixerEnd::Device(name, side) => {
                    let mut devices = graph.devices(*side);
                    let node = devices.find(|device| device.name == *name);
                    let place = node.map(|node| match side {
                        Direction::Playback => Place::Node(node.id),
                        Direction::Recording => recorded(graph, node.id),
                    });
                    place.into_iter().collect()
                }
                MixerEnd::Programs => {
                    let streams = graph.streams(Direction::Playback);
                    let streams = streams.filter(|stream| is_routable(stream, world.own_process));
                    streams.map(|stream| Place::Node(stream.id)).collect()
                }
            }
        };
        // The router cuts this link while the deck's microphone may hear itself, and makes it again.
        // A route must not become a circle with that.
        let microphone = |side| (world.resolve)(&DeviceRef::Microphone, side);
        if let (Some(feed), Some(microphone)) = (
            microphone(Direction::Playback),
            microphone(Direction::Recording),
        ) {
            ways.add(Place::Node(feed), recorded(graph, microphone));
        }
        for path in &world.config.mixer_paths {
            for from in places(&path.from) {
                for to in places(&path.to) {
                    ways.add(from.clone(), to);
                }
            }
        }
        ways
    }

    fn add(&mut self, from: Place, to: Place) {
        if from != to {
            self.next.entry(from).or_default().insert(to);
        }
    }

    /// The shortest way from one of `from` to one of `to`.
    fn find(&self, from: &[Place], to: &[Place]) -> Option<Vec<Place>> {
        let mut before: BTreeMap<&Place, Option<&Place>> =
            from.iter().map(|place| (place, None)).collect();
        let mut queue: VecDeque<&Place> = from.iter().collect();
        while let Some(place) = queue.pop_front() {
            if to.contains(place) {
                let mut way = vec![place.clone()];
                let mut at = place;
                while let Some(Some(previous)) = before.get(at) {
                    way.push((*previous).clone());
                    at = previous;
                }
                way.reverse();
                return Some(way);
            }
            for next in self.next.get(place).into_iter().flatten() {
                if !before.contains_key(next) {
                    before.insert(next, Some(place));
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// These places and everything that is heard at them.
    fn leading_to(&self, to: &[Place]) -> BTreeSet<Place> {
        let mut before: BTreeMap<&Place, Vec<&Place>> = BTreeMap::new();
        for (from, next) in &self.next {
            for to in next {
                before.entry(to).or_default().push(from);
            }
        }
        let mut seen: BTreeSet<Place> = to.iter().cloned().collect();
        let mut queue: Vec<&Place> = to.iter().collect();
        while let Some(place) = queue.pop() {
            for from in before.get(place).into_iter().flatten() {
                if seen.insert((*from).clone()) {
                    queue.push(from);
                }
            }
        }
        seen
    }

    /// Everything that hears one of these places.
    fn heard_at(&self, from: &[Place]) -> BTreeSet<Place> {
        let mut seen: BTreeSet<Place> = from.iter().cloned().collect();
        let mut queue: Vec<Place> = from.to_vec();
        while let Some(place) = queue.pop() {
            for next in self.next.get(&place).into_iter().flatten() {
                if seen.insert(next.clone()) {
                    queue.push(next.clone());
                }
            }
        }
        seen
    }
}

/// Plans all routes. An earlier one comes first where two do not go together.
pub(crate) fn plan(world: &World<'_>) -> Vec<Planned> {
    let mut planner = Planner {
        world,
        ways: Ways::new(world),
        moved: BTreeMap::new(),
        voiced: BTreeSet::new(),
        cables: world.cables.clone(),
        taken: BTreeMap::new(),
    };
    let routes = &world.config.routes;
    let planned = routes.iter().enumerate().map(|(index, route)| Planned {
        id: route.id.clone(),
        need: planner.route(route, &routes[..index]),
    });
    planned.collect()
}

struct Planner<'a> {
    world: &'a World<'a>,
    ways: Ways,
    /// Where routes move streams to.
    moved: BTreeMap<NodeId, NodeId>,
    /// The cables, by their users, that a job plays the user's microphone into already.
    voiced: BTreeSet<String>,
    /// The cables that are left, and who has the others.
    cables: Vec<VirtualCable>,
    taken: BTreeMap<String, VirtualCable>,
}

/// One end of a route.
#[derive(Default)]
struct End {
    nodes: Vec<NodeId>,
    places: Vec<Place>,
}

impl End {
    fn of(nodes: Vec<NodeId>) -> Self {
        Self {
            places: nodes.iter().copied().map(Place::Node).collect(),
            nodes,
        }
    }
}

impl Planner<'_> {
    fn route(&mut self, route: &AudioRoute, earlier: &[AudioRoute]) -> Result<Need, Stop> {
        if !route.enabled || !self.world.config.enabled {
            return Err(Stop::Off);
        }
        route.check(earlier)?;
        let source = self.source(route)?;
        let mut need = if self.world.capabilities.port_links {
            self.by_links(route, &source)?
        } else {
            self.by_job(route, &source)?
        };
        need.sources = source.nodes;
        Ok(need)
    }

    fn node(&self, id: NodeId) -> Option<&Node> {
        self.world.graph.node(id)
    }

    /// The device at one end, or what to wait for.
    fn device(&self, device: &RouteDevice, side: Direction) -> Result<NodeId, Stop> {
        let graph = self.world.graph;
        let is_silence = |node: &Node| {
            (self.world.node_of)(&DeckDevice::Silence).is_some_and(|silence| silence == node.id)
        };
        let found = match &device.name {
            // It is the default while there is no real one.
            None => match (side, self.world.inherited) {
                (Direction::Recording, Some(real)) => real.and_then(|id| graph.node(id)),
                _ => (graph.default_device(side)).filter(|device| !is_silence(device)),
            },
            Some(name) => graph.device(side, name),
        };
        found.map(|node| node.id).ok_or_else(|| {
            let label = match (&device.name, side) {
                (None, Direction::Playback) => "an output",
                (None, Direction::Recording) => "a microphone",
                (Some(name), _) if device.label.is_empty() => name,
                (Some(_), _) => &device.label,
            };
            Stop::Waiting(format!("{label} to be connected"))
        })
    }

    fn streams(&self, direction: Direction, fits: impl Fn(&Node) -> bool) -> Vec<NodeId> {
        let streams = self.world.graph.streams(direction);
        streams
            .filter(|stream| is_routable(stream, self.world.own_process) && fits(stream))
            .map(|stream| stream.id)
            .collect()
    }

    fn source(&self, route: &AudioRoute) -> Result<End, Stop> {
        let world = self.world;
        match &route.source {
            RouteSource::App { app, title } => {
                if title.is_some() && !world.capabilities.port_links {
                    return Err(Stop::Failed(RoutingError::unsupported(
                        "taking a single stream of an application",
                        "choose everything that the application plays",
                    )));
                }
                let key = title
                    .as_ref()
                    .map(|title| (route.id.clone(), title.clone()));
                let adopted = key.and_then(|key| world.adopted.get(&key));
                let streams = self.streams(Direction::Playback, |stream| {
                    let has_title = title.as_ref().is_none_or(|title| {
                        stream.media_name == *title
                            || adopted.is_some_and(|known| known.contains(&stream.serial))
                    });
                    has_title && app.matches(stream)
                });
                if streams.is_empty() {
                    let what = match title {
                        Some(title) => format!("{} to play “{title}”", app.label()),
                        None => format!("{} to play something", app.label()),
                    };
                    return Err(Stop::Waiting(what));
                }
                Ok(End::of(streams))
            }
            RouteSource::Input { device } => {
                let device = self.device(device, Direction::Recording)?;
                Ok(End {
                    nodes: vec![device],
                    places: vec![recorded(world.graph, device)],
                })
            }
            RouteSource::Output { device } => {
                Ok(End::of(vec![self.device(device, Direction::Playback)?]))
            }
            RouteSource::Deck { sound } => self.deck(sound),
        }
    }

    /// A sound of the deck: the device that has it, or only its place if it has to be carried.
    fn deck(&self, sound: &DeckSound) -> Result<End, Stop> {
        let world = self.world;
        let place = Place::Sound(sound.clone());
        let carried = End {
            nodes: Vec::new(),
            places: vec![place.clone()],
        };
        let (device, played, recorded) = match sound {
            DeckSound::Stream => (DeviceRef::Stream, true, Direction::Playback),
            DeckSound::Microphone => (DeviceRef::Microphone, true, Direction::Recording),
            DeckSound::Channel(id) => (DeviceRef::Channel(id.clone()), false, Direction::Playback),
            DeckSound::Monitor | DeckSound::Soundboard => return Ok(carried),
        };
        let is_carried = !world.capabilities.port_links;
        // The mixer has its own mixes always, and a channel for as long as that is on.
        if is_carried && played {
            return Ok(carried);
        }
        if played {
            // The user may have sent the mix to another output than the one that is made for it.
            let output = (world.resolve)(&device, Direction::Playback);
            let output = output.and_then(|id| self.node(id));
            let is_there = output.is_some_and(|output| {
                let to = MixerEnd::Device(output.name.clone(), Direction::Playback);
                let from = MixerEnd::Sound(sound.clone());
                let mut paths = world.config.mixer_paths.iter();
                paths.any(|path| path.from == from && path.to == to)
            });
            if !is_there {
                return Ok(carried);
            }
        }
        match (world.resolve)(&device, recorded) {
            Some(_) if is_carried => Ok(carried),
            Some(node) => Ok(End {
                nodes: vec![node],
                places: vec![Place::Node(node), place],
            }),
            None => Err(match (world.unresolved)(&device, recorded) {
                Some(error) => Stop::Failed(error),
                None => Stop::Waiting("the mixer".to_owned()),
            }),
        }
    }

    /// The streams of an application that hears a route.
    fn listeners(&self, app: &AppRef) -> Result<Vec<NodeId>, Stop> {
        let streams = self.streams(Direction::Recording, |stream| {
            !stream.captures_monitor && app.matches(stream)
        });
        if streams.is_empty() {
            return Err(Stop::Waiting(format!("{} to record", app.label())));
        }
        Ok(streams)
    }

    /// Refuses a route that would feed back, and notes the way of one that does not. Returns a
    /// warning if people in a call may hear themselves.
    fn connect(
        &mut self,
        route: &AudioRoute,
        source: &End,
        heard: &[Place],
    ) -> Result<Option<String>, Stop> {
        if let Some(way) = self.ways.find(heard, &source.places) {
            let text = self.circle(route, &way);
            return Err(Stop::Failed(RoutingError::Feedback(text)));
        }
        let graph = self.world.graph;
        let reached = self.ways.heard_at(heard);
        let listeners = reached.iter().filter_map(|place| match place {
            Place::Node(id) => graph.node(*id),
            Place::Input(_) | Place::Sound(_) => None,
        });
        let listeners = listeners.filter(|node| {
            node.stream_direction() == Some(Direction::Recording)
                && is_routable(node, self.world.own_process)
        });
        let mut warning = None;
        for listener in listeners {
            let app = AppRef::of(listener);
            // Its streams may be called something else than the application.
            let label = match &route.destination {
                RouteDestination::App { app: chosen, .. } if chosen.is_same(&app) => chosen.label(),
                _ => app.label(),
            };
            let is_same =
                |stream: &Node| app.matches(stream) || stream.app.is_same_process(&listener.app);
            let own = source.nodes.iter().filter_map(|id| graph.node(*id));
            if matches!(route.source, RouteSource::App { title: None, .. })
                && own.into_iter().any(is_same)
            {
                return Err(Stop::Failed(own_sound(label)));
            }
            let played: Vec<Place> = self
                .streams(Direction::Playback, is_same)
                .into_iter()
                .filter(|stream| !source.nodes.contains(stream))
                .map(Place::Node)
                .collect();
            if self.ways.find(&played, &source.places).is_some() {
                warning = Some(format!(
                    "What {label} plays is part of this sound. In a call, the others hear \
                     themselves: let {label} play somewhere else."
                ));
            }
        }
        for from in &source.places {
            for to in heard {
                let is_new = !(self.ways.next.get(from)).is_some_and(|known| known.contains(to));
                self.ways.add(from.clone(), to.clone());
                if is_new {
                    let title = route.title(self.world.config);
                    self.ways.routes.insert((from.clone(), to.clone()), title);
                }
            }
        }
        Ok(warning)
    }

    /// A warning if the source, or something that is mixed into it, is heard at `ends` without this
    /// route as well: people would hear it twice, one a little after the other.
    fn twice(&self, app: &AppRef, source: &End, ends: &[Place]) -> Option<String> {
        let ways = &self.ways;
        let parts = ways.leading_to(&source.places);
        let heard = ways.leading_to(ends);
        let both: BTreeSet<&Place> = parts.intersection(&heard).collect();
        // Not the channel and what plays into it, but only the channel.
        let last = both.iter().filter(|place| {
            let mut next = ways.next.get(*place).into_iter().flatten();
            !next.any(|next| both.contains(next))
        });
        let last: Vec<Place> = last.map(|place| (*place).clone()).collect();
        if last.is_empty() {
            return None;
        }
        let through = last.iter().map(|place| {
            let way = ways.find(std::slice::from_ref(place), ends)?;
            let [.., before, end] = &way[..] else {
                return None;
            };
            if let Some(title) = ways.routes.get(&(before.clone(), end.clone())) {
                return Some(format!("the route “{title}”"));
            }
            // An application hears what is before it.
            let is_app = |id: &NodeId| self.node(*id)?.stream_direction();
            match end {
                Place::Node(id) if is_app(id).is_some() => {
                    (way.len() > 2).then(|| self.device_name(before))
                }
                end => Some(self.device_name(end)),
            }
        });
        let through: BTreeSet<Option<String>> = through.collect();
        let through = match through.first() {
            Some(Some(name)) if through.len() == 1 => format!(", through {name}"),
            _ => String::new(),
        };
        let app = app.label();
        let is_whole = last.iter().any(|place| source.places.contains(place));
        if is_whole {
            let what = self.name(source.places.first()?);
            return Some(format!(
                "{app} hears this already{through}: {what} would sound twice."
            ));
        }
        let mut names: Vec<String> = last.iter().map(|place| self.name(place)).collect();
        names.sort();
        names.dedup();
        let more = names.len().saturating_sub(3);
        names.truncate(3);
        let mut names = names.join(", ");
        if more > 0 {
            names.push_str(&format!(" and {more} more"));
        }
        Some(format!(
            "{app} hears a part of this already{through}. This would sound twice: {names}."
        ))
    }

    /// What applications call a device, rather than what it has the sound of.
    fn device_name(&self, place: &Place) -> String {
        match place {
            Place::Node(id) | Place::Input(id) => match self.node(*id) {
                Some(node) => node.label().to_owned(),
                None => self.name(place),
            },
            Place::Sound(_) => self.name(place),
        }
    }

    /// Says how a sound would come back to where it is taken from, and what to do about it. `way`
    /// leads from the destination to the source.
    fn circle(&self, route: &AudioRoute, way: &[Place]) -> String {
        let choose = match &route.destination {
            RouteDestination::Output { .. } => "Choose another output",
            RouteDestination::App { .. } => "Choose another application",
            RouteDestination::Microphone { .. } => "Choose another destination",
        };
        // A device of the deck and the sound that it has are the same to people.
        let mut names: Vec<String> = way.iter().map(|place| self.name(place)).collect();
        names.dedup();
        if names.len() < 2 {
            let what = match &route.source {
                RouteSource::Output { device } if device.name.is_none() => {
                    format!("the sound of the default output ({})", names.concat())
                }
                RouteSource::Output { .. } => format!("the sound of {}", names.concat()),
                _ => names.concat(),
            };
            return format!("this would send {what} back to itself and howl. {choose}");
        }
        if let Some(source) = names.last().cloned() {
            names.insert(0, source);
        }
        let links = || way.windows(2);
        let out_of_mix = links().find_map(|link| {
            let mix = match &link[1] {
                Place::Sound(DeckSound::Monitor) => "monitor mix",
                Place::Sound(DeckSound::Stream) => "stream mix",
                Place::Sound(DeckSound::Microphone) => "microphone",
                _ => return None,
            };
            let what = match &link[0] {
                Place::Sound(_) => format!("the {}", self.name(&link[0])),
                _ => self.name(&link[0]),
            };
            Some(format!("take {what} out of the {mix}"))
        });
        let without_route = || {
            let title = links().find_map(|link| {
                let ends = (link[0].clone(), link[1].clone());
                self.ways.routes.get(&ends)
            })?;
            Some(format!("switch off the route “{title}”"))
        };
        let or = match out_of_mix.or_else(without_route) {
            Some(other) => format!(", or {other}"),
            None => String::new(),
        };
        format!("this would howl: {}. {choose}{or}", names.join(" → "))
    }

    /// What people call a place.
    fn name(&self, place: &Place) -> String {
        let config = self.world.config;
        let id = match place {
            Place::Sound(sound) => return sound.label(config),
            Place::Node(id) | Place::Input(id) => *id,
        };
        let is = |device: &DeviceRef| {
            let sides = [Direction::Playback, Direction::Recording];
            (sides.into_iter()).any(|side| (self.world.resolve)(device, side) == Some(id))
        };
        let channels = config.channels.iter();
        let mut channels = channels.map(|channel| DeckSound::Channel(channel.id.clone()));
        let of_channel = channels.find(|sound| match sound {
            DeckSound::Channel(id) => is(&DeviceRef::Channel(id.clone())),
            _ => false,
        });
        if let Some(sound) = of_channel {
            return sound.label(config);
        }
        let Some(node) = self.node(id) else {
            return "a device".to_owned();
        };
        // Otherwise the user has chosen a device of their own for it, which they know by its name.
        if node.owner.is_some() {
            for (device, sound) in [
                (DeviceRef::Stream, DeckSound::Stream),
                (DeviceRef::Microphone, DeckSound::Microphone),
            ] {
                if is(&device) {
                    return sound.label(config);
                }
            }
        }
        node.label().to_owned()
    }

    /// The node of a virtual device that the route needs.
    fn own(&self, device: &DeckDevice) -> Result<NodeId, Stop> {
        let node = (self.world.node_of)(device);
        node.ok_or_else(|| match (self.world.problem_of)(device) {
            Some(error) => Stop::Failed(error),
            None => Stop::Waiting("its audio device".to_owned()),
        })
    }

    /// Whether this route is the one that moves the stream to `device`. Otherwise it has to be linked:
    /// another route has it, or the user has put it elsewhere.
    fn takes(&mut self, stream: NodeId, device: NodeId) -> bool {
        let is_overridden = self
            .node(stream)
            .is_some_and(|s| (self.world.is_overridden)(s));
        !is_overridden && *self.moved.entry(stream).or_insert(device) == device
    }

    /// PipeWire: everything is a link between ports.
    fn by_links(&mut self, route: &AudioRoute, source: &End) -> Result<Need, Stop> {
        let (bus, microphone) = devices(route);
        let destinations = match &route.destination {
            RouteDestination::App { app, .. } => self.listeners(app)?,
            RouteDestination::Output { device } => {
                vec![self.device(device, Direction::Playback)?]
            }
            RouteDestination::Microphone { .. } => Vec::new(),
        };
        // Refused before anything is made for it.
        let behind = (self.world.node_of)(&DeckDevice::RouteEffects(route.id.clone()));
        let made = [Some(&bus), microphone.as_ref()].into_iter().flatten();
        let made = made.filter_map(|device| (self.world.node_of)(device));
        let heard = made.chain(behind).chain(destinations.iter().copied());
        let heard: Vec<Place> = heard.map(Place::Node).collect();
        let twice = match &route.destination {
            RouteDestination::App {
                app,
                keep_microphone: true,
            } => {
                let ends = destinations.iter().copied().map(Place::Node);
                self.twice(app, source, &ends.collect::<Vec<_>>())
            }
            _ => None,
        };
        let warning = both(self.connect(route, source, &heard)?, twice);
        if self.world.is_trial {
            return Ok(Need {
                destinations,
                warning,
                ..Need::default()
            });
        }
        let bus = self.own(&bus)?;
        // Until it is there, the route goes without effects.
        let behind = behind.filter(|_| self.world.config.route_effects);
        let is_ready = self.world.effects_ready.contains(&route.id);
        let last = behind.filter(|_| is_ready).unwrap_or(bus);
        let microphone = microphone.map(|device| self.own(&device)).transpose()?;
        let destinations = match destinations.is_empty() {
            true => microphone.into_iter().collect(),
            false => destinations,
        };

        let mut need = Need {
            bus: Some(bus),
            last: Some(last),
            warning,
            ..Need::default()
        };
        let graph = self.world.graph;
        let is_app = matches!(route.source, RouteSource::App { .. });
        let of_monitor = matches!(route.source, RouteSource::Output { .. })
            || matches!(&route.source, RouteSource::Deck { sound } if *sound != DeckSound::Microphone);
        for stream in &source.nodes {
            if is_app && !route.keep_audible && self.takes(*stream, bus) {
                need.moves.push(PlannedRoute {
                    stream: *stream,
                    device: bus,
                    mode: RouteMode::Move,
                    direction: Direction::Playback,
                });
            } else {
                need.links.extend(into_bus(graph, *stream, bus, of_monitor));
            }
        }
        if source.nodes.is_empty()
            && let RouteSource::Deck { sound } = &route.source
        {
            let input = CarryInput::Deck(sound.clone());
            let job = self.job_into(route, input, bus, CarryEffects::None);
            need.jobs.push(job);
        }
        if let Some(behind) = behind {
            let input = CarryInput::Device {
                name: self.node(bus).map(|n| n.name.clone()).unwrap_or_default(),
                side: Direction::Playback,
            };
            let job = self.job_into(route, input, behind, CarryEffects::Detour);
            need.jobs.push(job);
        }

        // Who hears the bus itself: everybody but the applications that are moved to the microphone.
        let mut direct = Vec::new();
        for destination in &destinations {
            match microphone {
                Some(microphone) if *destination == microphone => {}
                Some(microphone) if self.takes(*destination, microphone) => {
                    need.moves.push(PlannedRoute {
                        stream: *destination,
                        device: microphone,
                        mode: RouteMode::Move,
                        direction: Direction::Recording,
                    });
                }
                _ => direct.push(*destination),
            }
        }
        direct.extend(microphone);
        // Both sides go to the same place, there or here, and would be twice as loud.
        let inputs = |node| audio_ports(graph, node, PortDirection::Input);
        let is_folded = route.mono || direct.iter().any(|node| inputs(*node).len() == 1);
        for node in &direct {
            need.links.extend(out_of_bus(graph, last, *node, is_folded));
        }
        let volume = f32::from(route.volume) / 100.0;
        let (level, muted) = (self.world.config.route_master).apply(volume, route.muted);
        let fold = if is_folded { HALF } else { 1.0 };
        need.levels = match last == bus {
            true => vec![(bus, level * fold, muted)],
            // The effects are between the two. The mute is behind them as well, for what they still sound.
            false => vec![(bus, volume, route.muted)],
        };
        if let Some(behind) = behind {
            let level = RouteMaster::rest(volume, level);
            need.levels.push((behind, level * fold, muted));
        }
        if let RouteDestination::Microphone { .. } = &route.destination {
            let node = microphone.and_then(|id| self.node(id));
            need.microphone = node.map(|node| node.label().to_owned());
        }
        need.destinations = destinations;
        Ok(need)
    }

    /// The job that takes a sound into an output of this route, which does the rest.
    fn job_into(
        &self,
        route: &AudioRoute,
        input: CarryInput,
        output: NodeId,
        effects: CarryEffects,
    ) -> CarryJob {
        CarryJob {
            route: route.id.clone(),
            inputs: vec![input],
            besides: Vec::new(),
            output: self
                .node(output)
                .map(|n| n.name.clone())
                .unwrap_or_default(),
            volume: 100,
            muted: false,
            mono: false,
            master: RouteMaster::default(),
            effects,
        }
    }

    /// The cable that `user` has, or the next one that is left. `name` prefers one that is called so.
    fn cable(&mut self, user: &str, name: Option<&str>) -> Option<VirtualCable> {
        if let Some(cable) = self.taken.get(user) {
            return Some(cable.clone());
        }
        let is_called = |cable: &VirtualCable| {
            name.is_some_and(|name| {
                let name = name.trim().to_lowercase();
                cable.description.to_lowercase().starts_with(&name)
            })
        };
        let at = self.cables.iter().position(is_called).unwrap_or(0);
        if at >= self.cables.len() {
            return None;
        }
        let cable = self.cables.remove(at);
        self.taken.insert(user.to_owned(), cable.clone());
        Some(cable)
    }

    /// Lets the private output of a route have what an application plays, and returns what to record.
    fn tap(
        &mut self,
        route: &AudioRoute,
        source: &End,
        bus: NodeId,
        need: &mut Need,
    ) -> CarryInput {
        let mut copies = Vec::new();
        for stream in &source.nodes {
            if !route.keep_audible && self.takes(*stream, bus) {
                need.moves.push(PlannedRoute {
                    stream: *stream,
                    device: bus,
                    mode: RouteMode::Move,
                    direction: Direction::Playback,
                });
            } else {
                copies.push(*stream);
            }
        }
        need.copies = Some(copies);
        need.bus = Some(bus);
        CarryInput::Device {
            name: self.node(bus).map(|n| n.name.clone()).unwrap_or_default(),
            side: Direction::Playback,
        }
    }

    /// Windows and macOS: this program records the source and plays it to the destination.
    fn by_job(&mut self, route: &AudioRoute, source: &End) -> Result<Need, Stop> {
        let world = self.world;
        let capabilities = world.capabilities;
        let graph = world.graph;
        let name_of = |id: NodeId| graph.node(id).map(|n| n.name.clone()).unwrap_or_default();
        let mut need = Need::default();
        let mut inputs = Vec::new();
        let mut besides = Vec::new();
        let mut voiced = None;
        let mut twice = None;
        let output = match &route.destination {
            RouteDestination::Output { device } => {
                let device = self.device(device, Direction::Playback)?;
                need.destinations = vec![device];
                device
            }
            RouteDestination::Microphone { name } => {
                let user = route.destination.microphone().unwrap_or_default();
                let cable = self.cable(&user, Some(name));
                let cable = cable.ok_or_else(|| no_cable(world, "a virtual microphone"))?;
                need.destinations = cable.source.into_iter().collect();
                need.microphone = Some(cable.description.clone());
                let sink = cable.sink;
                let sink = sink.ok_or_else(|| no_cable(world, "a virtual microphone"))?;
                need.cables.push(sink);
                sink
            }
            RouteDestination::App {
                app,
                keep_microphone,
            } => {
                if !capabilities.move_recording {
                    return Err(Stop::Failed(RoutingError::unsupported(
                        "giving an application another microphone",
                        "send the sound to a virtual microphone, and choose that in the settings \
                         of the application",
                    )));
                }
                let listeners = self.listeners(app)?;
                let user = format!("{APP_MICROPHONE}{}", app.key());
                let cable = self.cable(&user, None);
                let what = "sending a sound to an application";
                let cable = cable.ok_or_else(|| no_cable(world, what))?;
                let ends = cable.sink.zip(cable.source);
                let (sink, microphone) = ends.ok_or_else(|| no_cable(world, what))?;
                need.cables.push(sink);
                for stream in &listeners {
                    if self.takes(*stream, microphone) {
                        need.moves.push(PlannedRoute {
                            stream: *stream,
                            device: microphone,
                            mode: RouteMode::Move,
                            direction: Direction::Recording,
                        });
                    }
                }
                if need.moves.is_empty() {
                    return Err(Stop::Failed(RoutingError::Invalid(format!(
                        "another microphone was chosen for {}: switch the route off and on to use \
                         it again",
                        app.label()
                    ))));
                }
                let own = graph.default_device(Direction::Recording);
                // All routes into an application share its cable, where the microphone is to be
                // heard once.
                if *keep_microphone
                    && !self.voiced.contains(&user)
                    && let Some(own) = own.filter(|own| own.id != microphone)
                {
                    besides.push(CarryInput::Device {
                        name: own.name.clone(),
                        side: Direction::Recording,
                    });
                    voiced = Some(user);
                }
                // What the microphone has in it is heard with it, whichever route brings that.
                if *keep_microphone && let Some(own) = own.filter(|own| own.id != microphone) {
                    let ends = [recorded(graph, own.id), Place::Node(sink)];
                    twice = self.twice(app, source, &ends);
                }
                need.destinations = listeners;
                sink
            }
        };
        match &route.source {
            RouteSource::App { .. } if capabilities.private_sinks => {
                if !capabilities.move_playback {
                    return Err(Stop::Failed(RoutingError::unsupported(
                        "recording what an application plays",
                        "update to macOS 14.6 or newer",
                    )));
                }
                match self.own(&devices(route).0) {
                    Err(_) if self.world.is_trial => {}
                    bus => inputs.push(self.tap(route, source, bus?, &mut need)),
                }
            }
            RouteSource::App { app, .. } => {
                let program = source.nodes.iter().filter_map(|id| graph.node(*id));
                let program = program.map(|stream| &stream.app.binary);
                let program = program.chain([&app.binary]).find(|name| !name.is_empty());
                let program = program.ok_or_else(|| {
                    RoutingError::NotFound(format!("the program of {}", app.label()))
                })?;
                inputs.push(CarryInput::Program(program.clone()));
                if !route.keep_audible {
                    let what = "taking an application off its output";
                    if !capabilities.move_playback {
                        return Err(Stop::Failed(RoutingError::unsupported(
                            what,
                            "keep it audible where it plays, or turn it down there",
                        )));
                    }
                    let aside = self.cable(&format!("aside:{}", route.id), None);
                    let aside = aside.and_then(|cable| cable.sink);
                    let aside = aside.ok_or_else(|| no_cable(world, what))?;
                    need.cables.push(aside);
                    for stream in &source.nodes {
                        if self.takes(*stream, aside) {
                            need.moves.push(PlannedRoute {
                                stream: *stream,
                                device: aside,
                                mode: RouteMode::Move,
                                direction: Direction::Playback,
                            });
                        }
                    }
                }
            }
            RouteSource::Input { .. } | RouteSource::Output { .. } => {
                let side = match &route.source {
                    RouteSource::Input { .. } => Direction::Recording,
                    _ => Direction::Playback,
                };
                inputs.extend(source.nodes.iter().map(|id| CarryInput::Device {
                    name: name_of(*id),
                    side,
                }));
            }
            RouteSource::Deck { sound } => inputs.push(CarryInput::Deck(sound.clone())),
        }
        let mut heard = vec![Place::Node(output)];
        heard.extend(need.destinations.iter().copied().map(Place::Node));
        need.warning = both(self.connect(route, source, &heard)?, twice);
        self.voiced.extend(voiced);
        need.jobs.push(CarryJob {
            route: route.id.clone(),
            inputs,
            besides,
            output: name_of(output),
            volume: route.volume,
            muted: route.muted,
            mono: route.mono,
            master: self.world.config.route_master,
            // Also while there are none, so that nothing starts anew with the first.
            effects: CarryEffects::Inside,
        });
        Ok(need)
    }
}

/// Two warnings as one text.
fn both(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (first, second) => first.or(second),
    }
}

/// The error where a driver is missing that makes virtual devices.
fn no_cable(world: &World<'_>, what: &str) -> RoutingError {
    if let Some(missing) = (world.config).missing_cables(world.graph, world.capabilities) {
        let hint = format!("{missing} {}", MissingCables::CHOICES);
        return RoutingError::unsupported(what, hint);
    }
    let hint = if cfg!(target_os = "macos") {
        "macOS needs a driver for this: install BlackHole (brew install blackhole-2ch). Rizzy Deck's \
         own microphone and stream output use one each, so install blackhole-16ch or blackhole-64ch \
         as well, or switch these off in the routing settings"
    } else {
        "Windows needs a virtual cable for this that nothing else uses. VB-CABLE is one, and its packs \
         A+B and C+D add two each (https://vb-audio.com/Cable/). You can also mark the output and the \
         input of another product as a cable under App Router, Apps"
    };
    RoutingError::unsupported(what, hint)
}

/// The part of the stereo image that a channel belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Both,
    /// Bass, which the other channels have as well.
    None,
}

fn side_of(channel: &str) -> Option<Side> {
    Some(match channel.to_ascii_uppercase().as_str() {
        "FL" | "SL" | "RL" | "FLC" | "TFL" | "TRL" | "TSL" => Side::Left,
        "FR" | "SR" | "RR" | "FRC" | "TFR" | "TRR" | "TSR" => Side::Right,
        "MONO" | "FC" | "RC" | "TC" | "TFC" | "TRC" => Side::Both,
        "LFE" | "LFE2" => Side::None,
        _ => return None,
    })
}

fn audio_ports(graph: &Graph, node: NodeId, direction: PortDirection) -> Vec<&Port> {
    let mut ports = graph.ports_of(node, direction);
    ports.retain(|port| port.is_audio);
    ports
}

/// The sides of ports in order. The first two of an interface with numbered channels are a pair, and
/// a single one is both.
fn sides(ports: &[&Port]) -> Vec<Side> {
    if let [_] = ports {
        return vec![Side::Both];
    }
    let named: Vec<_> = ports.iter().map(|port| side_of(&port.channel)).collect();
    if named.iter().any(Option::is_some) {
        return named.into_iter().map(|s| s.unwrap_or(Side::None)).collect();
    }
    let numbered = [Side::Left, Side::Right].into_iter();
    let numbered = numbered.chain(std::iter::repeat(Side::None));
    numbered.take(ports.len()).collect()
}

/// The links from a source to a bus. Every channel is heard, those of a surround sound on the side
/// where they belong.
fn into_bus(graph: &Graph, source: NodeId, bus: NodeId, of_monitor: bool) -> Vec<(PortId, PortId)> {
    let mut outputs = audio_ports(graph, source, PortDirection::Output);
    // An interface that plays and records has both kinds.
    if outputs.iter().any(|port| port.is_monitor == of_monitor) {
        outputs.retain(|port| port.is_monitor == of_monitor);
    }
    let inputs = audio_ports(graph, bus, PortDirection::Input);
    let mut links = Vec::new();
    for (output, from) in outputs.iter().zip(sides(&outputs)) {
        for (input, to) in inputs.iter().zip(sides(&inputs)) {
            if from != Side::None && (from == to || from == Side::Both || to == Side::Both) {
                links.push((output.id, input.id));
            }
        }
    }
    links
}

/// The links from a bus to whoever hears it: its left and right side, and `folded` both to both.
fn out_of_bus(
    graph: &Graph,
    bus: NodeId,
    destination: NodeId,
    folded: bool,
) -> Vec<(PortId, PortId)> {
    let outputs = audio_ports(graph, bus, PortDirection::Output);
    let inputs = audio_ports(graph, destination, PortDirection::Input);
    let is_front = |port: &&&Port| {
        inputs.len() <= 2
            || matches!(
                port.channel.to_ascii_uppercase().as_str(),
                "FL" | "FR" | "MONO"
            )
    };
    let mut front: Vec<&Port> = inputs.iter().filter(is_front).copied().collect();
    if front.is_empty() {
        front = inputs.iter().take(2).copied().collect();
    }
    let mut links = Vec::new();
    for (output, from) in outputs.iter().zip(sides(&outputs)) {
        for (input, to) in front.iter().zip(sides(&front)) {
            if folded || from == to || to == Side::Both {
                links.push((output.id, input.id));
            }
        }
    }
    links
}
