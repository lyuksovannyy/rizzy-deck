use super::*;
use crate::device::{Capabilities, DeviceSpec};
use crate::family::tests::FakeProcesses;
use crate::family::{Processes, launcher_of};
use crate::graph::tests::{add_node, link};
use crate::graph::{Defaults, NodeClass, Volume};
use crate::mic::{MicControl, MicRules};
use crate::ownership::{OwnerTag, stale_devices};
use crate::rules::RoutingRule;

/// An audio server in memory, whose streams go to the default device by themselves.
struct Fake {
    live: Arc<crate::live::LiveGraph>,
    graph: Mutex<Graph>,
    next: Mutex<u64>,
    owner: OwnerTag,
    capabilities: Capabilities,
    /// What the streams belong to that have a process id.
    processes: Arc<FakeProcesses>,
    calls: Mutex<Vec<String>>,
    /// Those that played into a sink when it was removed. WirePlumber asks them to pause.
    paused: Mutex<Vec<String>>,
    /// While there is one, a removal waits for a message.
    gate: Mutex<Option<flume::Receiver<()>>>,
    /// How many devices were removed together, each time.
    removals: Mutex<Vec<usize>>,
    /// Whether there was a deadline, at each change of it.
    deadlines: Mutex<Vec<Option<Instant>>>,
    /// Errors for the next attempts to create a device.
    failures: Mutex<Vec<RoutingError>>,
    /// Moves and removed links are not confirmed, as after the deadline.
    is_unconfirmed: Mutex<bool>,
    /// There is always a chosen default, and it exists.
    is_strict: Mutex<bool>,
    call_microphone: Mutex<Option<String>>,
    /// How many of the next removals of a device do not work.
    refused_removals: Mutex<usize>,
    /// How many of the next changes of a default do not work.
    refused_defaults: Mutex<usize>,
    /// What the mixer records for the deck's microphone.
    recorded: Mutex<Vec<String>>,
    /// How often the router has left the deck's microphone with sound that comes back to it.
    echoes: Mutex<usize>,
    /// The muted devices that let sound through, with their levels.
    passing: Mutex<HashMap<NodeId, f32>>,
}

/// Marks a link that no session manager made.
const BY_HAND: u64 = 1 << 63;

impl Fake {
    fn new() -> Arc<Self> {
        Self::with(Capabilities {
            virtual_sinks: true,
            virtual_sources: true,
            port_links: true,
            move_playback: true,
            move_recording: true,
            live_events: true,
            set_defaults: true,
            max_device_level: 2.0,
            max_stream_level: 2.0,
            ..Capabilities::none()
        })
    }

    fn with(capabilities: Capabilities) -> Arc<Self> {
        let fake = Self {
            live: Arc::default(),
            graph: Mutex::default(),
            next: Mutex::new(100),
            owner: OwnerTag::current("test"),
            capabilities,
            processes: Arc::default(),
            calls: Mutex::default(),
            paused: Mutex::default(),
            gate: Mutex::default(),
            removals: Mutex::default(),
            deadlines: Mutex::default(),
            failures: Mutex::default(),
            is_unconfirmed: Mutex::default(),
            is_strict: Mutex::default(),
            call_microphone: Mutex::default(),
            refused_removals: Mutex::default(),
            refused_defaults: Mutex::default(),
            recorded: Mutex::default(),
            echoes: Mutex::default(),
            passing: Mutex::default(),
        };
        fake.boot();
        Arc::new(fake)
    }

    /// Starts the server, with the serials it always starts with.
    fn boot(&self) {
        *self.next.lock() = 100;
        let fake = self;
        fake.add("speakers", NodeClass::Sink);
        fake.add("mic", NodeClass::Source);
        fake.change(|g| {
            g.defaults.sink = Some("speakers".into());
            g.defaults.source = Some("mic".into());
            g.has_session_manager = true;
        });
    }

    /// Ends the server, and everything in it.
    fn crash(&self) {
        self.change(|g| *g = Graph::default());
        self.live.events.publish(GraphEvent::Disconnected);
    }

    fn calls(&self, part: &str) -> usize {
        let calls = self.calls.lock();
        calls.iter().filter(|c| c.contains(part)).count()
    }

    fn change<T>(&self, change: impl FnOnce(&mut Graph) -> T) -> T {
        let mut graph = self.graph.lock();
        let result = change(&mut graph);
        self.live.set(graph.clone());
        result
    }

    fn add(&self, name: &str, class: NodeClass) -> NodeId {
        let id = {
            let mut next = self.next.lock();
            *next += 1;
            *next
        };
        self.change(|g| {
            let node = add_node(g, id, name, class.clone(), &["FL", "FR"]);
            let stream = g.nodes.get_mut(&node).unwrap();
            stream.volume = Some(Volume {
                level: 1.0,
                muted: false,
            });
            settle(g, node);
            node
        })
    }

    /// A stream of the process with this number.
    fn add_of(&self, name: &str, class: NodeClass, process: u32) -> NodeId {
        let id = self.add(name, class);
        self.change(|g| g.nodes.get_mut(&id).unwrap().app.process_id = Some(process));
        id
    }

    fn device_of(&self, stream: NodeId) -> Vec<String> {
        let graph = self.live.get();
        let devices = graph.devices_of(stream);
        devices
            .iter()
            .map(|d| graph.nodes[d].name.clone())
            .collect()
    }

    /// What to call the change of a link.
    fn link_name(&self, change: &str, output: PortId, input: PortId) -> String {
        let graph = self.live.get();
        let name = |port| {
            let node = graph
                .ports
                .get(&port)
                .and_then(|port| graph.node(port.node));
            node.map_or("nothing", |node| &node.name).to_owned()
        };
        format!("{change} {} {}", name(output), name(input))
    }

    fn confirm<T>(&self, done: T) -> Result<T> {
        if *self.is_unconfirmed.lock() {
            return Err(RoutingError::NotApplied("no answer".into()));
        }
        Ok(done)
    }

    fn call(&self, text: String) {
        self.calls.lock().push(text);
    }

    /// A program that makes the input `name` out of `from`, or out of the default input.
    fn add_filter(&self, name: &str, from: Option<&str>) {
        self.add(name, NodeClass::Source);
        let input = self.add(&format!("{name} input"), NodeClass::RecordingStream);
        self.change(|g| {
            let from = from.map(|from| g.node_by_name(from).unwrap().serial.to_string());
            for node in g.nodes.values_mut().filter(|n| n.name.starts_with(name)) {
                node.link_group = Some(name.to_owned());
                node.is_virtual = true;
            }
            let node = g.nodes.get_mut(&input).unwrap();
            node.is_filter = true;
            node.target = from;
            settle_filters(g);
        });
    }

    /// Counts the echo that there would be after a change by the router.
    fn listen(&self) {
        let graph = self.live.get();
        let find = |name: &str| graph.node_by_name(name).map(|n| n.id);
        let pair = ["test.microphone_feed", "test.microphone"].map(find);
        let [Some(feed), Some(ours)] = pair else {
            return;
        };
        let recorded = self.recorded.lock();
        let mut recorded = recorded.iter().filter_map(|name| find(name));
        if graph.links_between(feed, ours).next().is_some()
            && recorded.any(|input| graph.is_heard_in(ours, input))
        {
            *self.echoes.lock() += 1;
        }
    }
}

/// Filters follow the default input at once, but do not record themselves.
fn settle_filters(g: &mut Graph) {
    let inputs = g.nodes.values().filter(|n| n.is_filter);
    let inputs: Vec<_> = inputs.map(|n| (n.id, n.link_group.clone())).collect();
    for (input, group) in inputs {
        settle(g, input);
        let itself = |id| g.nodes[&id].link_group == group;
        if g.devices_of(input).into_iter().any(itself) {
            g.links.retain(|l| l.input_node != input);
            let mic = g.node_by_name("mic").map(|n| n.id);
            if let Some(mic) = mic {
                link(g, mic, input);
            }
        }
    }
}

/// Connects a stream to its target or the default device, as a session manager would.
fn settle(g: &mut Graph, stream: NodeId) {
    let node = &g.nodes[&stream];
    let Some(direction) = node.stream_direction() else {
        return;
    };
    let target = node.target.as_ref().and_then(|t| t.parse().ok());
    let target = target.and_then(|t| g.node_by_serial(t));
    let device = target.or_else(|| g.default_device(direction)).map(|d| d.id);
    // The links of others stay, and ports that they connect cannot be linked again.
    g.links
        .retain(|l| (l.output_node != stream && l.input_node != stream) || l.id & BY_HAND != 0);
    if let Some(device) = device {
        let (output, input) = match direction {
            Direction::Playback => (stream, device),
            Direction::Recording => (device, stream),
        };
        if !g.is_linked(output, input) {
            link(g, output, input);
        }
    }
}

fn remove_node(g: &mut Graph, id: NodeId) {
    g.nodes.remove(&id);
    g.ports.retain(|_, p| p.node != id);
    let streams: Vec<_> = g
        .links
        .iter()
        .map(|l| (l.output_node, l.input_node))
        .collect();
    g.links
        .retain(|l| l.output_node != id && l.input_node != id);
    for (output, input) in streams {
        if input == id && g.nodes.contains_key(&output) {
            settle(g, output);
        }
        if output == id && g.nodes.contains_key(&input) {
            settle(g, input);
        }
    }
}

impl RoutingBackend for Fake {
    fn name(&self) -> &'static str {
        "Fake"
    }
    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }
    fn graph(&self) -> Arc<Graph> {
        self.live.get()
    }
    fn processes(&self) -> Arc<dyn Processes> {
        self.processes.clone()
    }
    fn snapshot(&self) -> Result<Graph> {
        Ok(self.graph.lock().clone())
    }
    fn subscribe(&self) -> flume::Receiver<GraphEvent> {
        self.live.events.subscribe()
    }
    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
        self.call(format!("create {}", spec.name));
        if let Some(error) = self.failures.lock().pop() {
            return Err(error);
        }
        if !self.capabilities.virtual_sinks {
            let feature = format!("creating {:?}", spec.description);
            return Err(RoutingError::unsupported(feature, "install a cable"));
        }
        if spec.name.contains("broken") {
            return Err(RoutingError::Invalid("broken".into()));
        }
        let class = match spec.direction {
            Direction::Playback => NodeClass::Sink,
            Direction::Recording => NodeClass::Source,
        };
        if self.capabilities.private_sinks && !spec.name.contains(".channel.") {
            let feature = format!("creating {:?}", spec.description);
            return Err(RoutingError::unsupported(feature, "install a cable"));
        }
        let node = self.add(&spec.name, class);
        self.change(|g| {
            let n = g.nodes.get_mut(&node).unwrap();
            n.owner = Some(self.owner.clone());
            n.description.clone_from(&spec.description);
            if spec.direction == Direction::Recording {
                // The inputs of the virtual microphone.
                for (index, channel) in ["FL", "FR"].into_iter().enumerate() {
                    let id = PortId(node.0 * 100 + 50 + index as u64);
                    let port = crate::graph::Port {
                        id,
                        node,
                        index: index as u32,
                        name: channel.to_owned(),
                        direction: crate::graph::PortDirection::Input,
                        channel: channel.to_owned(),
                        is_monitor: false,
                        is_audio: true,
                    };
                    g.ports.insert(id, port);
                }
            }
        });
        Ok(VirtualDevice {
            node,
            serial: node.0,
            spec: spec.clone(),
        })
    }
    fn remove_devices(&self, devices: &[VirtualDevice]) -> Vec<Result<()>> {
        self.removals.lock().push(devices.len());
        devices.iter().map(|d| self.remove_device(d)).collect()
    }
    fn set_deadline(&self, at: Option<Instant>) {
        self.deadlines.lock().push(at);
    }
    fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
        self.call(format!("remove {}", device.spec.name));
        let gate = self.gate.lock().clone();
        if let Some(gate) = gate {
            let _ = gate.recv_timeout(Duration::from_secs(20));
        }
        let refused = &mut *self.refused_removals.lock();
        if *refused > 0 {
            *refused -= 1;
            return Err(RoutingError::NotApplied("it stays".into()));
        }
        let graph = self.live.get();
        let into = graph.links.iter().filter(|l| l.input_node == device.node);
        let from = into.filter_map(|l| graph.node(l.output_node));
        let players = from.filter(|n| n.stream_direction() == Some(Direction::Playback));
        let names = players.map(|n| format!("{} by {}", n.name, device.spec.name));
        self.paused.lock().extend(names);
        self.change(|g| remove_node(g, device.node));
        Ok(())
    }
    fn reclaim_stale(&self) -> Result<Vec<String>> {
        self.call("reclaim".to_owned());
        let stale = stale_devices(&self.live.get(), &self.owner, OwnerTag::is_alive);
        Ok(self.change(|g| {
            let names = stale.iter().map(|id| g.nodes[id].name.clone()).collect();
            stale.iter().for_each(|id| remove_node(g, *id));
            names
        }))
    }
    fn link_ports(&self, output: PortId, input: PortId) -> Result<()> {
        self.call(self.link_name("link", output, input));
        self.change(|g| {
            g.links.push(crate::graph::Link {
                id: BY_HAND | (output.0 * 10_000 + input.0),
                output_node: g.ports[&output].node,
                output_port: output,
                input_node: g.ports[&input].node,
                input_port: input,
            });
        });
        self.listen();
        Ok(())
    }
    fn unlink_ports(&self, output: PortId, input: PortId) -> Result<()> {
        self.call(self.link_name("unlink", output, input));
        let same = |l: &crate::graph::Link| l.output_port == output && l.input_port == input;
        self.change(|g| g.links.retain(|l| !same(l)));
        self.confirm(())
    }
    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome> {
        let id = *self.next.lock() + 1;
        self.change(|g| {
            let name = device.map(|d| g.nodes[&d].name.clone());
            self.call(format!("move {} {name:?}", g.nodes[&stream].name));
            let node = g.nodes.get_mut(&stream).unwrap();
            node.target = device.map(|d| d.to_string());
            if node.media_name == "paused" {
                return Ok(MoveOutcome::Pending);
            }
            if !self.capabilities.moves_whole_process {
                settle(g, stream);
                return self.confirm(MoveOutcome::Moved);
            }
            // The application opens a new stream on the other device.
            *self.next.lock() = id;
            let old = g.nodes[&stream].clone();
            remove_node(g, stream);
            let new = add_node(g, id, &old.name, old.class.clone(), &["FL", "FR"]);
            g.nodes.insert(
                new,
                Node {
                    id: new,
                    serial: id,
                    ..old
                },
            );
            settle(g, new);
            Ok(MoveOutcome::Moved)
        })
    }
    fn set_volume(&self, node: NodeId, level: f32) -> Result<()> {
        self.change(|g| {
            g.nodes
                .get_mut(&node)
                .unwrap()
                .volume
                .as_mut()
                .unwrap()
                .level = level
        });
        Ok(())
    }
    fn set_sounds_through_mute(&self, node: NodeId, level: Option<f32>) -> Result<()> {
        self.call(format!("sounds through mute {node} {level:?}"));
        match level {
            Some(level) => self.passing.lock().insert(node, level),
            None => self.passing.lock().remove(&node),
        };
        Ok(())
    }
    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()> {
        self.call(format!("mute {node} {muted}"));
        self.change(|g| {
            g.nodes
                .get_mut(&node)
                .unwrap()
                .volume
                .as_mut()
                .unwrap()
                .muted = muted
        });
        Ok(())
    }
    fn set_default(&self, direction: Direction, name: Option<&str>) -> Result<()> {
        self.call(format!("default {direction:?} {name:?}"));
        let refused = &mut *self.refused_defaults.lock();
        if *refused > 0 {
            *refused -= 1;
            return Err(RoutingError::NotApplied("no answer".into()));
        }
        if *self.is_strict.lock() {
            let graph = self.live.get();
            let name = name.ok_or_else(|| RoutingError::Invalid("choose one".into()))?;
            let node = graph.node_by_name(name);
            node.ok_or_else(|| RoutingError::NotFound(name.into()))?;
        }
        self.change(|g| {
            g.configured_defaults
                .set(direction, name.map(str::to_owned));
            let fallback = match direction {
                Direction::Playback => "speakers",
                Direction::Recording => "mic",
            };
            let effective = name.unwrap_or(fallback);
            g.defaults.set(direction, Some(effective.to_owned()));
            if direction == Direction::Playback {
                // Those that nobody has sent elsewhere follow it.
                let streams = g.streams(direction).filter(|s| s.target.is_none());
                let streams: Vec<_> = streams.map(|s| s.id).collect();
                streams.into_iter().for_each(|stream| settle(g, stream));
            }
            settle_filters(g);
        });
        self.listen();
        Ok(())
    }
    fn default_call_microphone(&self) -> Option<String> {
        self.call_microphone.lock().clone()
    }
    fn set_default_call_microphone(&self, name: &str) -> Result<()> {
        *self.call_microphone.lock() = Some(name.to_owned());
        Ok(())
    }
}

fn options() -> RouterOptions {
    RouterOptions {
        namespace: "test".into(),
        linger: Duration::from_millis(300),
        ..RouterOptions::default()
    }
}

fn start(fake: &Arc<Fake>, config: RoutingConfig) -> Router {
    let router = Router::start(fake.clone(), config, options()).unwrap();
    assert_eq!(router.reconcile(), []);
    router
}

fn with_rules(rules: Vec<RoutingRule>) -> RoutingConfig {
    RoutingConfig {
        rules,
        ..RoutingConfig::default()
    }
}

/// Changes the configuration and applies it.
fn reconfigure(router: &Router, change: impl FnOnce(&mut RoutingConfig)) -> Vec<RoutingError> {
    let mut config = router.config();
    change(&mut config);
    router.set_config(config);
    router.reconcile()
}

fn music() -> DeviceRef {
    DeviceRef::Channel("music".into())
}

/// Waits for the worker thread.
#[track_caller]
fn eventually(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "it did not happen");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn devices_come_and_go() {
    let fake = Fake::new();
    let before = fake.live.get();
    let router = start(&fake, RoutingConfig::default());
    assert_eq!(router.devices().len(), 8);
    let feed = router.resolve(&DeviceRef::Microphone, Direction::Playback);
    let microphone = router.resolve(&DeviceRef::Microphone, Direction::Recording);
    let (feed, microphone) = (feed.unwrap(), microphone.unwrap());
    assert_eq!(microphone.description, "Rizzy Deck Microphone");
    assert!(fake.live.get().is_linked(feed.id, microphone.id));
    assert_eq!(router.resolve(&music(), Direction::Recording), None);

    let mut config = router.config();
    config.microphone_device = false;
    config.channels.truncate(1);
    config.channels[0].name = "Games".into();
    router.set_config(config);
    eventually(|| router.devices().len() == 2);
    let game = DeviceRef::Channel("game".into());
    let game = router.resolve(&game, Direction::Playback).unwrap();
    assert_eq!(game.description, "Rizzy Deck: Games");

    assert_eq!(router.shutdown(), []);
    assert_eq!(fake.live.get(), before);
}

#[test]
fn a_device_that_vanishes_is_created_again() {
    let fake = Fake::new();
    let router = start(&fake, RoutingConfig::default());
    let id = router.devices()[&DeckDevice::Stream].node;
    fake.change(|g| remove_node(g, id));
    // For a moment there is none.
    let now = || Some(router.devices().get(&DeckDevice::Stream)?.node);
    eventually(|| now().is_some_and(|node| node != id));
}

#[test]
fn rules_apply_to_streams_as_they_appear_and_are_undone() {
    let fake = Fake::new();
    let rules = vec![RoutingRule::playback("spotify", music())];
    let router = start(
        &fake,
        RoutingConfig {
            rules,
            ..Default::default()
        },
    );
    let events = router.subscribe();
    let spotify = fake.add("Spotify", NodeClass::PlaybackStream);
    let other = fake.add("Other", NodeClass::PlaybackStream);
    eventually(|| fake.device_of(spotify) == ["test.channel.music"]);
    assert_eq!(fake.device_of(other), ["speakers"]);
    let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
    let expected = RouterEvent::Routed {
        app: "Spotify".into(),
        device: "Rizzy Deck: Music".into(),
        mode: RouteMode::Move,
    };
    assert_eq!(event, expected);

    // The user moves it away: the rule does not fight that.
    let speakers = fake.live.get().node_by_name("speakers").unwrap().id;
    fake.move_stream(spotify, Some(speakers)).unwrap();
    router.reconcile();
    assert_eq!(fake.device_of(spotify), ["speakers"]);

    // Moved by hand through the router: later rules do not touch it.
    router.move_stream(other, Some(&DeviceRef::Stream)).unwrap();
    let mut config = router.config();
    config.rules = vec![RoutingRule::playback("*", music())];
    router.set_config(config);
    let third = fake.add("Third", NodeClass::PlaybackStream);
    eventually(|| fake.device_of(third) == ["test.channel.music"]);
    assert_eq!(fake.device_of(other), ["test.stream"]);
    router.move_stream(other, None).unwrap();
    eventually(|| fake.device_of(other) == ["test.channel.music"]);

    let mut config = router.config();
    config.rules.clear();
    router.set_config(config);
    eventually(|| fake.device_of(third) == ["speakers"]);
}

#[test]
fn the_rule_that_moved_a_stream_is_known() {
    let fake = Fake::new();
    let off = RoutingRule {
        enabled: false,
        ..RoutingRule::playback("Spotify", DeviceRef::Stream)
    };
    let router = start(
        &fake,
        with_rules(vec![
            off,
            RoutingRule::playback("Alarm", DeviceRef::Default),
            RoutingRule::playback("Spotify", music()),
            RoutingRule::playback("Other", DeviceRef::Stream).copying(),
        ]),
    );
    let events = router.subscribe();
    let spotify = fake.add("Spotify", NodeClass::PlaybackStream);
    let alarm = fake.add("Alarm", NodeClass::PlaybackStream);
    fake.add("Other", NodeClass::PlaybackStream);
    let user = RuleOwner::User;
    let both = Why::from([(spotify, user(2)), (alarm, user(1))]);
    // The place in the list of the user, also with rules that are off.
    eventually(|| router.why() == both);
    assert!(events.try_iter().any(|e| e == RouterEvent::WhyChanged));
    router.reconcile();
    router.reconcile();
    assert!(!events.try_iter().any(|e| e == RouterEvent::WhyChanged));

    // Somebody else has moved it.
    let speakers = fake.live.get().node_by_name("speakers").unwrap().id;
    let device = fake
        .live
        .get()
        .node_by_name("test.channel.music")
        .unwrap()
        .id;
    fake.move_stream(spotify, Some(speakers)).unwrap();
    router.reconcile();
    assert_eq!(router.why(), [(alarm, user(1))].into());
    let by_hand = BTreeMap::from([(spotify, MovedBy::Hand)]);
    assert_eq!(router.moved(), by_hand);
    fake.move_stream(spotify, Some(device)).unwrap();
    router.reconcile();
    assert_eq!(router.why(), both);
    // By hand, even to the same device.
    router.move_stream(spotify, Some(&music())).unwrap();
    router.reconcile();
    assert_eq!(router.why(), [(alarm, user(1))].into());
    assert_eq!(router.moved(), by_hand);
    router.move_stream(spotify, None).unwrap();
    router.reconcile();
    assert_eq!(router.why(), both);
    assert!(router.moved().is_empty());

    reconfigure(&router, |config| drop(config.rules.remove(0)));
    assert_eq!(router.why(), [(spotify, user(1)), (alarm, user(0))].into());
    // Without a session manager nothing is decided.
    fake.change(|g| g.has_session_manager = false);
    eventually(|| router.why().is_empty());
    fake.change(|g| g.has_session_manager = true);
    eventually(|| router.why().len() == 2);
    reconfigure(&router, |config| config.enabled = false);
    assert!(router.why().is_empty());
}

/// Steam with one game: 10 and 20. The game plays.
fn with_a_game(fake: &Fake) -> NodeId {
    let processes = &fake.processes;
    processes.start(10, 1, 100, "steam", &["/usr/lib/steam/steam"]);
    processes.start(20, 10, 200, "peak", &["/opt/peak"]);
    fake.add_of("PEAK", NodeClass::PlaybackStream, 20)
}

#[test]
fn a_rule_for_a_launcher_takes_its_games() {
    let fake = Fake::new();
    let first = with_a_game(&fake);
    let other = fake.add("Spotify", NodeClass::PlaybackStream);
    let steam = RoutingRule::playback("Steam", music());
    let router = start(&fake, with_rules(vec![steam.clone()]));
    assert_eq!(fake.device_of(first), ["speakers"]);
    assert!(fake.processes.looks.lock().is_empty(), "nobody asks");
    assert!(!*fake.processes.remembers.lock());

    reconfigure(&router, |config| {
        config.rules = vec![steam.clone().with_children()];
    });
    eventually(|| fake.device_of(first) == ["test.channel.music"]);
    assert_eq!(fake.device_of(other), ["speakers"]);
    assert_eq!(router.why(), [(first, RuleOwner::User(0))].into());
    assert!(*fake.processes.remembers.lock());

    // It opens another stream after Steam has ended.
    fake.processes.end(10);
    let second = fake.add_of("PEAK", NodeClass::PlaybackStream, 20);
    eventually(|| fake.device_of(second) == ["test.channel.music"]);
    assert_eq!(fake.device_of(first), ["test.channel.music"]);

    reconfigure(&router, |config| config.rules.clear());
    eventually(|| fake.device_of(first) == ["speakers"] && fake.device_of(second) == ["speakers"]);
    assert!(!*fake.processes.remembers.lock());
}

/// The first rule in the list decides, whichever is the narrower one.
#[test]
fn launcher_rules_have_their_place_in_the_list() {
    let fake = Fake::new();
    let game = with_a_game(&fake);
    let own = RoutingRule::playback("PEAK", DeviceRef::Channel("system".into()));
    let steam = RoutingRule::playback("Steam", music()).with_children();
    let router = start(&fake, with_rules(vec![own.clone(), steam.clone()]));
    eventually(|| fake.device_of(game) == ["test.channel.system"]);
    reconfigure(&router, |config| {
        config.rules = vec![steam.clone(), own.clone()];
    });
    eventually(|| fake.device_of(game) == ["test.channel.music"]);
    // "Leave this game alone" in front of it.
    let alone = RoutingRule::playback("PEAK", DeviceRef::Default);
    reconfigure(&router, |config| config.rules = vec![alone, steam.clone()]);
    eventually(|| fake.device_of(game) == ["speakers"]);
    assert_eq!(router.why(), [(game, RuleOwner::User(0))].into());
    // Copies are for what it starts as well.
    reconfigure(&router, |config| config.rules = vec![steam.copying()]);
    eventually(|| fake.device_of(game) == ["speakers", "test.channel.music"]);
}

/// Steam records its games itself. Only a rule for that program may give it a microphone instead.
#[test]
fn a_launcher_rule_leaves_recordings_of_an_output_alone() {
    let fake = Fake::new();
    with_a_game(&fake);
    let voice = fake.add_of("Voice", NodeClass::RecordingStream, 20);
    let video = fake.add_of("Video", NodeClass::RecordingStream, 20);
    fake.change(|g| g.nodes.get_mut(&video).unwrap().captures_monitor = true);
    let rule = RoutingRule::recording("Steam", DeviceRef::Microphone).with_children();
    let config = RoutingConfig {
        system_microphone: false,
        ..with_rules(vec![rule])
    };
    let router = start(&fake, config);
    eventually(|| fake.device_of(voice) == ["test.microphone"]);
    assert_eq!(fake.device_of(video), ["mic"]);
    assert_eq!(router.why(), [(voice, RuleOwner::User(0))].into());
}

#[test]
fn whoever_asks_is_told_what_started_an_application() {
    let fake = Fake::new();
    let game = with_a_game(&fake);
    let other = fake.add("Spotify", NodeClass::PlaybackStream);
    let router = start(&fake, RoutingConfig::default());
    let families = router.families();
    assert!(!families.contains_key(&other));
    let graph = fake.live.get();
    let app = &graph.nodes[&game].app;
    let launcher = launcher_of(app, families.get(&game).map(|f| &**f));
    assert_eq!(launcher.map(|l| l.name), Some("Steam"));
}

#[test]
fn streams_go_back_to_their_own_target() {
    let fake = Fake::new();
    let headset = fake.add("headset", NodeClass::Sink);
    let app = fake.add("App", NodeClass::PlaybackStream);
    fake.move_stream(app, Some(headset)).unwrap();
    let rules = vec![RoutingRule::playback("app", music())];
    let router = start(
        &fake,
        RoutingConfig {
            rules,
            ..Default::default()
        },
    );
    assert_eq!(fake.device_of(app), ["test.channel.music"]);
    drop(router);
    assert_eq!(fake.device_of(app), ["headset"]);
}

#[test]
fn automatic_modes_add_links_and_remove_them() {
    let fake = Fake::new();
    let player = fake.add("Player", NodeClass::PlaybackStream);
    let caller = fake.add("Caller", NodeClass::RecordingStream);
    let config = RoutingConfig {
        auto_capture: true,
        auto_streaming: true,
        ..Default::default()
    };
    let router = start(&fake, config);
    assert_eq!(fake.device_of(player), ["speakers", "test.microphone_feed"]);
    assert_eq!(fake.device_of(caller), ["mic", "test.microphone"]);
    let late = fake.add("Late", NodeClass::PlaybackStream);
    eventually(|| fake.device_of(late).len() == 2);
    router.set_config(RoutingConfig::default());
    eventually(|| fake.device_of(player) == ["speakers"] && fake.device_of(caller) == ["mic"]);
}

#[test]
fn defaults_are_changed_and_restored() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("defaults.json");
    let fake = Fake::new();
    let config = RoutingConfig {
        default_sink: Some(DeviceRef::Channel("system".into())),
        default_source: Some(DeviceRef::Microphone),
        system_microphone: false,
        ..Default::default()
    };
    let options = RouterOptions {
        state_file: Some(file.clone()),
        ..options()
    };
    let new = || Router::start(fake.clone(), config.clone(), options.clone()).unwrap();
    let router = new();
    assert_eq!(router.reconcile(), []);
    let ours = Defaults {
        sink: Some("test.channel.system".into()),
        source: Some("test.microphone".into()),
    };
    assert_eq!(fake.live.get().defaults, ours);
    assert!(file.exists());

    // The user picks another microphone; that one stays.
    fake.set_default(Direction::Recording, Some("mic")).unwrap();
    router.reconcile();
    drop(router);
    let configured = &fake.live.get().configured_defaults;
    assert_eq!(configured.sink, None, "nothing was configured before");
    assert_eq!(configured.source.as_deref(), Some("mic"));
    assert!(!file.exists());

    // A crash: the file and the defaults stay behind, and the next run knows what was before.
    fake.set_default(Direction::Playback, Some("speakers"))
        .unwrap();
    let router = new();
    router.reconcile();
    let noted = std::fs::read(&file).unwrap();
    drop(router);
    std::fs::write(&file, noted).unwrap();
    fake.set_default(Direction::Playback, Some("test.channel.system"))
        .unwrap();
    let router = new();
    router.reconcile();
    drop(router);
    let configured = &fake.live.get().configured_defaults;
    assert_eq!(configured.sink.as_deref(), Some("speakers"));
}

#[test]
fn devices_of_a_crashed_run_are_removed_first() {
    let fake = Fake::new();
    let stale = fake.add("test.old", NodeClass::Sink);
    fake.change(|g| {
        let owner = OwnerTag {
            namespace: "test".into(),
            process_id: u32::MAX,
            started: 1,
        };
        g.nodes.get_mut(&stale).unwrap().owner = Some(owner);
    });
    let router = start(&fake, RoutingConfig::default());
    assert!(fake.live.get().node(stale).is_none());
    assert_eq!(fake.calls.lock()[0], "reclaim");
    drop(router);
}

#[test]
fn a_failure_is_reported_once_per_configuration() {
    let fake = Fake::new();
    let mut config = RoutingConfig::default();
    config.channels[0].id = "broken".into();
    let router = Router::start(fake.clone(), config.clone(), options()).unwrap();
    let broken = [RoutingError::Invalid("broken".into())];
    assert_eq!(router.reconcile(), broken);
    assert_eq!(router.devices().len(), 7);
    let events = router.subscribe();
    assert_eq!(router.reconcile(), broken, "it still does not work");
    assert_eq!(fake.calls("broken"), 1, "but it is not tried again");
    assert!(events.is_empty());
    router.set_config(config);
    eventually(|| fake.calls("broken") == 2);
}

/// The actions that failed, sorted.
fn failed(events: &flume::Receiver<RouterEvent>) -> Vec<String> {
    let actions = events.try_iter().filter_map(|e| match e {
        RouterEvent::Failed { action, .. } => Some(action),
        _ => None,
    });
    let mut actions: Vec<_> = actions.collect();
    actions.sort();
    actions
}

/// Waits until the worker has nothing to do, and starts with a new configuration.
fn quiet(fake: &Arc<Fake>) -> (Router, flume::Receiver<RouterEvent>) {
    let off = RoutingConfig {
        enabled: false,
        ..RoutingConfig::default()
    };
    let router = start(fake, off);
    let events = router.subscribe();
    (router, events)
}

#[test]
fn what_needs_a_driver_is_reported() {
    let fake = Fake::with(Capabilities {
        move_playback: true,
        moves_whole_process: true,
        set_defaults: true,
        ..Capabilities::none()
    });
    let (router, events) = quiet(&fake);
    let config = RoutingConfig {
        default_sink: Some(DeviceRef::Channel("system".into())),
        auto_capture: true,
        ..with_rules(vec![
            RoutingRule::playback("spotify", music()),
            RoutingRule::recording("discord", DeviceRef::Microphone),
        ])
    };
    router.set_config(config);
    let errors = router.reconcile();
    assert_eq!(
        failed(&events),
        [
            "apply routing rules", // recording
            "apply routing rules", // copies
            "apply the rule spotify -> channel:music",
            "create Rizzy Deck Microphone",
            "create Rizzy Deck Stream",
            "create Rizzy Deck: Browser",
            "create Rizzy Deck: Game",
            "create Rizzy Deck: Music",
            "create Rizzy Deck: System",
            "create Rizzy Deck: Voice Chat",
            "make channel:system the default device",
        ]
    );
    assert!(errors.len() >= 9);
    for error in &errors {
        assert!(matches!(error, RoutingError::Unsupported(_)), "{error}");
    }
    let text = errors.iter().map(|e| e.to_string()).collect::<String>();
    assert!(text.contains("install a cable. In the routing settings: set an installed device"));
    // Not again without a new configuration.
    assert_eq!(router.reconcile(), errors);
    assert_eq!(failed(&events), [""; 0]);

    // Installing cables helps at once. The microphone comes first.
    let sink = fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    let source = fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    let id = |device: &DeviceRef, direction| router.resolve(device, direction).map(|n| n.id);
    let sides =
        || [Direction::Playback, Direction::Recording].map(|d| id(&DeviceRef::Microphone, d));
    assert_eq!(sides(), [Some(sink), Some(source)]);
    assert_eq!(id(&DeviceRef::Stream, Direction::Playback), None);
    let second = fake.add("CABLE-B Input (VB-Audio Cable B)", NodeClass::Sink);
    fake.add("CABLE-B Output (VB-Audio Cable B)", NodeClass::Source);
    let cables = [sink, second];
    let used = [sides()[0], id(&DeviceRef::Stream, Direction::Playback)].map(Option::unwrap);
    assert!(used[0] != used[1] && used.iter().all(|id| cables.contains(id)));
    let left = router.reconcile();
    let text = left.iter().map(|e| e.to_string()).collect::<String>();
    assert!(!text.contains("Rizzy Deck Microphone") && !text.contains("Rizzy Deck Stream"));
    assert!(text.contains("Rizzy Deck: Music"));

    // A channel on the first cable leaves the second one to the microphone.
    let errors = reconfigure(&router, |c| {
        c.channels.retain(|c| c.id == "music");
        c.channels[0].device = Some("CABLE Input".into());
        c.stream_device = false;
        c.default_sink = None;
        c.auto_capture = false;
        c.rules.truncate(1);
    });
    assert_eq!(errors, []);
    assert_eq!(id(&music(), Direction::Playback), Some(sink));
    assert_eq!(sides()[0], Some(second));
    assert_eq!(fake.calls("remove"), 0);
}

#[test]
fn a_configured_device_that_is_missing_is_reported() {
    let fake = Fake::new();
    let (router, events) = quiet(&fake);
    let mut config = with_rules(vec![
        RoutingRule::playback("a", DeviceRef::Device("headset".into())),
        RoutingRule::playback("b", DeviceRef::Channel("nothing".into())),
        RoutingRule::recording("c", DeviceRef::Stream),
        RoutingRule {
            enabled: false,
            ..RoutingRule::playback("d", DeviceRef::Device("gone".into()))
        },
    ]);
    config.channels[0].device = Some("headset".into());
    config.stream_endpoint = Some("capture card".into());
    config.microphone_sink = Some("CABLE Input".into());
    config.default_source = Some(DeviceRef::Device("studio mic".into()));
    router.set_config(config);
    router.reconcile();
    assert_eq!(
        failed(&events),
        [
            "apply the rule a -> device:headset",
            "apply the rule b -> channel:nothing",
            "apply the rule c -> stream",
            "make device:studio mic the default device",
            "use channel:game (Playback)",
            "use microphone (Playback)",
            "use microphone (Recording)",
            "use stream (Playback)",
        ]
    );
    // Plugging it in is enough.
    fake.add("headset", NodeClass::Sink);
    let text = |errors: Vec<RoutingError>| format!("{errors:?}");
    let errors = text(router.reconcile());
    assert!(!errors.contains("headset") && errors.contains("capture card"));
}

#[test]
fn a_device_is_tried_again_after_a_temporary_failure() {
    let fake = Fake::new();
    let (router, events) = quiet(&fake);
    let slow = RoutingError::NotApplied("too slow".into());
    fake.failures.lock().push(slow.clone());
    router.set_config(RoutingConfig::default());
    let errors = router.reconcile();
    if fake.calls("create") == 1 {
        assert_eq!(errors, [slow], "the first timeout ends the pass");
    }
    eventually(|| router.devices().len() == 8);
    assert_eq!(router.reconcile(), []);
    assert_eq!(failed(&events).len(), 1);
    assert_eq!(fake.calls("create"), 9);
}

#[test]
fn nothing_is_tried_without_a_session_manager() {
    let fake = Fake::new();
    let app = fake.add("App", NodeClass::PlaybackStream);
    fake.change(|g| g.has_session_manager = false);
    let config = with_rules(vec![RoutingRule::playback("app", music())]);
    let router = Router::start(fake.clone(), config, options()).unwrap();
    let errors = router.reconcile();
    assert!(matches!(&errors[..], [RoutingError::Unavailable(_)]));
    assert_eq!(fake.calls(""), 0);
    fake.change(|g| g.has_session_manager = true);
    eventually(|| fake.device_of(app) == ["test.channel.music"]);
    assert_eq!(router.reconcile(), []);

    // A new one that has forgotten the move is told again.
    fake.change(|g| g.has_session_manager = false);
    router.reconcile();
    fake.change(|g| {
        g.nodes.get_mut(&app).unwrap().target = None;
        settle(g, app);
        g.has_session_manager = true;
    });
    eventually(|| fake.device_of(app) == ["test.channel.music"]);
}

#[test]
fn everything_is_made_anew_after_a_restart_of_the_server() {
    let fake = Fake::new();
    let config = RoutingConfig {
        auto_capture: true,
        ..with_rules(vec![RoutingRule::playback("app", music())])
    };
    let play = || fake.add("App", NodeClass::PlaybackStream);
    let expected = ["test.channel.music", "test.microphone_feed"];
    let router = start(&fake, config);
    let old = router.devices();
    let app = play();
    eventually(|| fake.device_of(app) == expected);

    fake.crash();
    eventually(|| router.devices().is_empty());
    assert!(matches!(
        &router.reconcile()[..],
        [RoutingError::Unavailable(_)]
    ));
    fake.boot();
    fake.live.events.publish(GraphEvent::Connected);
    eventually(|| router.devices().len() == 8);
    assert_eq!(router.reconcile(), []);
    let new = router.devices();
    assert!(
        old.values()
            .any(|o| new.values().any(|n| n.serial == o.serial)),
        "serials are used again"
    );
    let feed = new[&DeckDevice::MicrophoneFeed].node;
    let microphone = new[&DeckDevice::Microphone].node;
    assert!(fake.live.get().is_linked(feed, microphone));
    let app = play();
    eventually(|| fake.device_of(app) == expected);
    assert_eq!(router.shutdown(), []);
    assert_eq!(fake.live.get().devices(Direction::Playback).count(), 1);
}

#[test]
fn a_stream_moved_by_hand_follows_its_channel() {
    let fake = Fake::new();
    let router = start(&fake, RoutingConfig::default());
    let app = fake.add("App", NodeClass::PlaybackStream);
    let on_music = || fake.device_of(app) == ["test.channel.music"];
    let outcome = router.move_stream(app, Some(&music()));
    assert_eq!(outcome, Ok(MoveOutcome::Moved));
    let rename = |c: &mut RoutingConfig| c.channels[1].name = "Tunes".into();
    assert_eq!(reconfigure(&router, rename), []);
    let device = router.resolve(&music(), Direction::Playback).unwrap();
    assert_eq!(device.description, "Rizzy Deck: Tunes");
    assert!(on_music());
    let vanishing = router.devices()[&DeckDevice::Channel("music".into())].node;
    fake.change(|g| remove_node(g, vanishing));
    eventually(on_music);

    // Moved elsewhere by another program, it stays there.
    let speakers = fake.live.get().node_by_name("speakers").unwrap().id;
    fake.move_stream(app, Some(speakers)).unwrap();
    reconfigure(&router, |c| c.channels[1].name = "Music".into());
    assert_eq!(fake.device_of(app), ["speakers"]);

    // Without the channel, rules apply again.
    router.move_stream(app, Some(&music())).unwrap();
    let errors = reconfigure(&router, |c| {
        c.channels.remove(1);
        c.rules = vec![RoutingRule::playback("app", DeviceRef::Stream)];
    });
    assert_eq!(errors, []);
    assert_eq!(fake.device_of(app), ["test.stream"]);
}

#[test]
fn a_rule_holds_a_stream_that_was_there_by_default() {
    let fake = Fake::new();
    let system = || DeviceRef::Channel("system".into());
    let config = RoutingConfig {
        default_sink: Some(system()),
        ..with_rules(vec![RoutingRule::playback("app", system())])
    };
    let router = start(&fake, config);
    let app = fake.add("App", NodeClass::PlaybackStream);
    assert_eq!(fake.device_of(app), ["test.channel.system"]);
    router.reconcile();
    fake.set_default(Direction::Playback, Some("speakers"))
        .unwrap();
    fake.change(|g| settle(g, app));
    router.reconcile();
    assert_eq!(fake.device_of(app), ["test.channel.system"]);
}

#[test]
fn a_copy_does_not_take_the_links_of_a_move() {
    let fake = Fake::new();
    let app = fake.add("App", NodeClass::PlaybackStream);
    let rule = RoutingRule::playback("app", DeviceRef::Microphone);
    let config = RoutingConfig {
        auto_capture: true,
        ..with_rules(vec![rule.clone()])
    };
    let router = start(&fake, config);
    let feed = ["test.microphone_feed"];
    assert_eq!(fake.device_of(app), feed);
    reconfigure(&router, |c| c.auto_capture = false);
    assert_eq!(fake.device_of(app), feed);

    // The copy comes first, then the move.
    reconfigure(&router, |c| {
        c.auto_capture = true;
        c.rules.clear();
    });
    assert_eq!(fake.device_of(app), ["speakers", "test.microphone_feed"]);
    reconfigure(&router, |c| c.rules = vec![rule]);
    reconfigure(&router, |c| c.auto_capture = false);
    assert_eq!(fake.device_of(app), feed);

    // By hand.
    reconfigure(&router, |c| {
        c.auto_capture = true;
        c.rules.clear();
    });
    router
        .move_stream(app, Some(&DeviceRef::Microphone))
        .unwrap();
    reconfigure(&router, |c| c.auto_capture = false);
    assert_eq!(fake.device_of(app), feed);
}

#[test]
fn undoing_a_copy_leaves_links_that_were_there() {
    let fake = Fake::new();
    let app = fake.add("App", NodeClass::PlaybackStream);
    let router = start(&fake, RoutingConfig::default());
    let feed = router.devices()[&DeckDevice::MicrophoneFeed].node;
    let left = pair_ports(&fake.live.get(), app, feed)[0];
    fake.link_ports(left.0, left.1).unwrap();
    assert_eq!(reconfigure(&router, |c| c.auto_capture = true), []);
    assert!(fake.live.get().is_linked(app, feed));
    assert_eq!(reconfigure(&router, |c| c.auto_capture = false), []);
    let graph = fake.live.get();
    let links: Vec<_> = graph.links_between(app, feed).collect();
    assert_eq!(links.len(), 1);
    assert_eq!((links[0].output_port, links[0].input_port), left);
}

#[test]
fn a_paused_stream_is_routed_when_it_plays() {
    let fake = Fake::new();
    let router = start(&fake, with_rules(vec![RoutingRule::playback("*", music())]));
    let events = router.subscribe();
    // Not connected to anything yet.
    let app = fake.change(|g| {
        let app = add_node(g, 900, "App", NodeClass::PlaybackStream, &["FL", "FR"]);
        g.nodes.get_mut(&app).unwrap().media_name = "paused".into();
        app
    });
    eventually(|| fake.calls("move App") == 1);
    router.reconcile();
    let told: Vec<_> = events.try_iter().collect();
    assert_eq!(told, [RouterEvent::WhyChanged], "nothing has moved yet");
    fake.change(|g| settle(g, app));
    let event = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(event, RouterEvent::Routed { app, .. } if app == "App"));
    router.reconcile();
    assert!(events.is_empty());
    assert_eq!(fake.calls("move App"), 1);
}

#[test]
fn moves_are_remembered_by_process_where_streams_are_replaced() {
    let fake = Fake::with(Capabilities {
        moves_whole_process: true,
        ..Fake::new().capabilities.clone()
    });
    let router = start(&fake, with_rules(vec![RoutingRule::playback("*", music())]));
    let id = || {
        let graph = fake.live.get();
        graph.streams(Direction::Playback).next().map(|n| n.id)
    };
    let on = || id().map(|id| fake.device_of(id)).unwrap_or_default();
    let process = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "router::tests::sleeper", "--ignored"])
        .stdout(std::process::Stdio::null())
        .spawn();
    let mut process = process.unwrap();
    let play = || {
        fake.change(|g| {
            let app = add_node(g, 900, "App", NodeClass::PlaybackStream, &["FL", "FR"]);
            g.nodes.get_mut(&app).unwrap().app.process_id = Some(process.id());
            settle(g, app);
            app
        })
    };
    let first = play();
    eventually(|| on() == ["test.channel.music"]);
    assert_ne!(id(), Some(first), "a new stream");
    router.reconcile();
    assert_eq!(fake.calls("move App"), 1);

    // By hand, and the rule does not take it back.
    router
        .move_stream(id().unwrap(), Some(&DeviceRef::Stream))
        .unwrap();
    router.reconcile();
    assert_eq!(on(), ["test.stream"]);
    // The process closes its stream and opens another one, still where the user wants it.
    let last = id().unwrap();
    let target = fake.live.get().nodes[&last].target.clone();
    fake.change(|g| remove_node(g, last));
    router.reconcile();
    let calls = fake.calls("move App");
    fake.change(|g| {
        let app = add_node(g, 901, "App", NodeClass::PlaybackStream, &["FL", "FR"]);
        let node = g.nodes.get_mut(&app).unwrap();
        node.app.process_id = Some(process.id());
        node.target = target;
        settle(g, app);
    });
    router.reconcile();
    assert_eq!(on(), ["test.stream"]);
    assert_eq!(fake.calls("move App"), calls);

    // Back to what the rule says, and at the end to where it was at first.
    router.move_stream(id().unwrap(), None).unwrap();
    eventually(|| on() == ["test.channel.music"]);
    assert_eq!(router.shutdown(), []);
    assert_eq!(on(), ["speakers"]);
    let _ = process.kill();
    let _ = process.wait();
}

/// Another process for the test above.
#[test]
#[ignore = "a helper of another test"]
fn sleeper() {
    std::thread::sleep(Duration::from_secs(10));
}

#[test]
fn without_virtual_devices_an_installed_cable_is_used() {
    let fake = Fake::with(Capabilities {
        set_defaults: true,
        ..Capabilities::none()
    });
    let sink = fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    let source = fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    let mut config = RoutingConfig {
        stream_device: false,
        ..RoutingConfig::default()
    };
    config.channels.truncate(1);
    config.channels[0].device = Some("speakers".into());
    let router = start(&fake, config);
    assert!(router.devices().is_empty());
    let microphone = |direction| {
        let node = router.resolve(&DeviceRef::Microphone, direction);
        node.map(|n| n.id)
    };
    let both = [Some(sink), Some(source)];
    let sides = || [Direction::Playback, Direction::Recording].map(microphone);
    assert_eq!(sides(), both);
    let game = DeviceRef::Channel("game".into());
    assert!(router.resolve(&game, Direction::Playback).is_some());
    assert!(router.resolve(&music(), Direction::Playback).is_none());
    // The names of the driver's documentation, one side or both.
    let choose = |sink: Option<&str>, source: Option<&str>| {
        reconfigure(&router, |c| {
            c.microphone_sink = sink.map(str::to_owned);
            c.microphone_source = source.map(str::to_owned);
        })
    };
    assert_eq!(choose(Some("CABLE Input"), Some("CABLE Output")), []);
    assert_eq!(sides(), both);
    assert_eq!(choose(Some("CABLE Input"), None), []);
    assert_eq!(sides(), both);
}

#[test]
fn microphone_actions() {
    let fake = Fake::new();
    let discord = fake.add("Discord", NodeClass::RecordingStream);
    let obs = fake.add("OBS", NodeClass::RecordingStream);
    let microphone = MicControl::new(fake.as_ref());
    assert_eq!(microphone.toggle(), Ok(true));
    assert_eq!(microphone.is_muted(), Ok(true));
    assert_eq!(microphone.toggle(), Ok(false));
    assert_eq!(microphone.adjust_volume(5.0), Ok(2.0));
    let rules: MicRules = "discord, !all".parse().unwrap();
    assert_eq!(microphone.apply_rules(&rules, 0.8), Ok(2));
    let level = |id| fake.live.get().nodes[&id].volume.unwrap().level;
    assert_eq!((level(discord), level(obs)), (0.8, 0.0));
    assert_eq!(microphone.node().unwrap().volume.unwrap().level, 0.8);
    let nobody = microphone.with_device(NodeId(1));
    assert!(matches!(nobody.toggle(), Err(RoutingError::NotFound(_))));
}

#[test]
fn a_toggle_sees_what_the_last_poll_has_not() {
    let fake = Fake::with(Capabilities {
        live_events: false,
        ..Fake::new().capabilities.clone()
    });
    let microphone = MicControl::new(fake.as_ref());
    // Another program mutes it, and the graph in memory is from before.
    let id = microphone.node().unwrap().id;
    let volume = Volume {
        level: 0.5,
        muted: true,
    };
    fake.graph.lock().nodes.get_mut(&id).unwrap().volume = Some(volume);
    assert_eq!(microphone.is_muted(), Ok(true));
    assert_eq!(microphone.toggle(), Ok(false));
    assert_eq!(microphone.adjust_volume(0.25), Ok(0.75));
}

#[test]
fn the_desktop_is_what_plays_outside_the_channels() {
    let fake = Fake::new();
    let [game, ruled, manual] =
        ["game", "ruled", "manual"].map(|name| fake.add(name, NodeClass::PlaybackStream));
    fake.change(|g| {
        for (id, name) in [(game, "Game"), (ruled, "Ruled"), (manual, "Manual")] {
            g.nodes.get_mut(&id).unwrap().app.name = name.into();
        }
    });
    let music = DeviceRef::Channel("music".into());
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback("Ruled", music.clone())],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config);
    assert!(!router.devices().contains_key(&DeckDevice::Desktop));
    assert_eq!(reconfigure(&router, |c| c.desktop_device = true), []);
    assert_eq!(fake.device_of(game), ["speakers", "test.desktop"]);
    assert_eq!(fake.device_of(ruled), ["test.channel.music"]);
    assert_eq!(fake.device_of(manual), ["speakers", "test.desktop"]);

    // The mixer has it from now on.
    router.move_stream(manual, Some(&music)).unwrap();
    assert_eq!(router.reconcile(), []);
    assert_eq!(fake.device_of(manual), ["test.channel.music"]);
    router.move_stream(manual, None).unwrap();
    assert_eq!(router.reconcile(), []);
    assert_eq!(fake.device_of(manual), ["speakers", "test.desktop"]);

    // What follows a default device that is a channel is in the mixer, too.
    let system = DeviceRef::Channel("system".into());
    reconfigure(&router, |c| c.default_sink = Some(system));
    fake.change(|g| settle(g, game));
    assert_eq!(router.reconcile(), []);
    assert_eq!(fake.device_of(game), ["test.channel.system"]);

    let ended = |c: &mut RoutingConfig| {
        c.default_sink = None;
        c.desktop_device = false;
    };
    assert_eq!(reconfigure(&router, ended), []);
    assert!(!router.devices().contains_key(&DeckDevice::Desktop));
}

/// Whoever looks at the level of the desktop's sound changes nothing for those who play.
#[test]
fn a_copy_comes_and_goes_beside_what_plays() {
    let fake = Fake::new();
    let player = fake.add("Player", NodeClass::PlaybackStream);
    let router = start(&fake, RoutingConfig::default());
    let is_heard = |g: &Graph| {
        let speakers = g.node_by_name("speakers").unwrap().id;
        g.links_between(player, speakers)
            .cloned()
            .collect::<Vec<_>>()
    };
    let before = fake.live.get();
    let calls = || std::mem::take(&mut *fake.calls.lock());
    calls();
    let events = router.subscribe();
    let removed = |events: &flume::Receiver<RouterEvent>| {
        let gone = RouterEvent::DeviceRemoved(DeckDevice::Desktop);
        events.try_iter().filter(|event| *event == gone).count()
    };

    assert_eq!(reconfigure(&router, |c| c.desktop_device = true), []);
    let link = "link Player test.desktop";
    assert_eq!(calls(), ["create test.desktop", link, link]);
    let sink = router.devices()[&DeckDevice::Desktop].node;
    assert_eq!(reconfigure(&router, |c| c.desktop_device = false), []);
    let unlink = "unlink Player test.desktop";
    assert_eq!(calls(), [unlink, unlink]);
    assert_eq!(removed(&events), 1, "it is not for use any more");
    assert_eq!(
        router.resolve(&DeviceRef::Desktop, Direction::Playback),
        None
    );

    // Back in time: the same sink.
    assert_eq!(reconfigure(&router, |c| c.desktop_device = true), []);
    assert_eq!(calls(), [link, link]);
    assert_eq!(router.devices()[&DeckDevice::Desktop].node, sink);
    assert_eq!(reconfigure(&router, |c| c.desktop_device = false), []);
    assert_eq!(calls(), [unlink, unlink]);

    // Later it goes by itself, without anybody in it.
    eventually(|| fake.live.get().node(sink).is_none());
    assert_eq!(calls(), ["remove test.desktop"]);
    assert_eq!(*fake.paused.lock(), [""; 0]);
    let after = fake.live.get();
    assert_eq!(is_heard(&after), is_heard(&before));
    assert_eq!(after.node(player), before.node(player));
    assert_eq!(after.defaults, before.defaults);
    assert_eq!(after.configured_defaults, before.configured_defaults);
}

/// The pages ask while they are drawn, and are invited to by the message that a device goes.
#[test]
fn nobody_waits_for_a_removal_to_see_the_devices() {
    let fake = Fake::new();
    let router = Arc::new(start(&fake, RoutingConfig::default()));
    let kind = DeckDevice::Channel("music".into());
    let resolved = |router: &Router| router.resolve(&music(), Direction::Playback);
    assert!(router.devices().contains_key(&kind) && resolved(&router).is_some());
    let old = resolved(&router).unwrap().serial;
    let events = router.subscribe();
    let (open, gate) = flume::unbounded();
    *fake.gate.lock() = Some(gate);

    // With another name it is made anew.
    let mut config = router.config();
    let channel = config.channels.iter_mut().find(|c| c.id == "music");
    channel.unwrap().name = "Tunes".into();
    router.set_config(config);
    let gone = RouterEvent::DeviceRemoved(kind.clone());
    eventually(|| events.try_iter().any(|event| event == gone));
    eventually(|| fake.calls("remove test.channel.music") == 1);
    let (tell, told) = flume::bounded(1);
    let asked = router.clone();
    std::thread::spawn(move || {
        let seen = (asked.devices(), resolved(&asked), asked.config());
        let _ = tell.send(seen);
    });
    let seen = told.recv_timeout(Duration::from_secs(5));
    let (devices, node, _) = seen.expect("it waits for the removal");
    assert!(!devices.contains_key(&kind) && node.is_none(), "half gone");
    assert!(fake.live.get().node_by_serial(old).is_some(), "still there");

    *fake.gate.lock() = None;
    open.send(()).unwrap();
    eventually(|| router.devices().contains_key(&kind));
    assert_ne!(router.devices()[&kind].serial, old);
}

#[test]
fn the_end_empties_all_outputs_together_and_in_time() {
    let fake = Fake::new();
    let router = start(&fake, RoutingConfig::default());
    reconfigure(&router, |c| c.desktop_device = true);
    // One that lingers goes along.
    reconfigure(&router, |c| c.desktop_device = false);
    let count = router.devices().len() + 1;
    assert_eq!(*fake.removals.lock(), [0; 0]);
    let limit = Duration::from_secs(3);
    let started = Instant::now();
    assert_eq!(router.shutdown_within(limit), []);
    assert_eq!(*fake.removals.lock(), [count]);
    let deadlines = fake.deadlines.lock();
    let [Some(first), Some(last), None] = deadlines[..] else {
        panic!("{deadlines:?}");
    };
    assert!(first < last && last <= started + limit + Duration::from_millis(500));
    assert_eq!(fake.live.get().devices(Direction::Playback).count(), 1);
}

/// Three applications that play into the headphones, which are not the deck's: one is copied there and
/// two are moved. The copied one is also heard by the deck's microphone.
fn with_headphones(fake: &Arc<Fake>) -> (Router, NodeId, [NodeId; 2]) {
    fake.add("headphones", NodeClass::Sink);
    let copied = fake.add("Copied", NodeClass::PlaybackStream);
    let moved = ["Moved 1", "Moved 2"].map(|name| fake.add(name, NodeClass::PlaybackStream));
    let rule = |name: &str| RoutingRule::playback(name, DeviceRef::Device("headphones".into()));
    let copy = |rule: RoutingRule| RoutingRule {
        mode: RouteMode::Copy,
        ..rule
    };
    let config = with_rules(vec![
        copy(rule("Copied")),
        copy(RoutingRule::playback("Copied", DeviceRef::Microphone)),
        rule("Moved 1"),
        rule("Moved 2"),
    ]);
    let router = start(fake, config);
    let mut devices = fake.device_of(copied);
    devices.sort();
    assert_eq!(devices, ["headphones", "speakers", "test.microphone_feed"]);
    for stream in moved {
        assert_eq!(fake.device_of(stream), ["headphones"]);
    }
    (router, copied, moved)
}

/// The worker may have used up the first half of the time.
#[test]
fn a_late_end_still_undoes_what_would_outlast_it() {
    let fake = Fake::new();
    let (router, copied, moved) = with_headphones(&fake);
    *fake.is_unconfirmed.lock() = true;
    let now = Instant::now();
    let errors = router.inner.teardown(now, now + Duration::from_secs(60));
    // Both sides of the copy are gone, although the first was not confirmed.
    assert_eq!(fake.device_of(copied), ["speakers"]);
    assert_eq!(fake.calls("unlink Copied headphones"), 2);
    for stream in moved {
        assert_eq!(fake.device_of(stream), ["speakers"]);
    }
    // These go with the device.
    assert_eq!(fake.calls("unlink Copied test.microphone_feed"), 0);
    assert_eq!(errors.len(), 3, "{errors:?}");
}

#[test]
fn an_end_without_any_time_says_what_it_leaves_behind() {
    let fake = Fake::new();
    let (router, copied, moved) = with_headphones(&fake);
    let now = Instant::now();
    let errors = router.inner.teardown(now, now);
    let errors: Vec<_> = errors.iter().map(ToString::to_string).collect();
    for name in ["Copied", "Moved 1", "Moved 2"] {
        let is_named = |e: &&String| e.contains(&format!("{name} and headphones stay connected"));
        assert_eq!(errors.iter().filter(is_named).count(), 1, "{errors:?}");
    }
    assert_eq!(errors.len(), 3, "{errors:?}");
    assert_eq!(fake.device_of(copied).len(), 2);
    assert_eq!(fake.device_of(moved[0]), ["headphones"]);
    // The devices go in any case.
    let left = fake.live.get().devices(Direction::Playback).count();
    assert_eq!(left, 2, "speakers and headphones");
}

#[test]
fn a_sink_goes_only_after_those_who_play_into_it() {
    let fake = Fake::new();
    let [ruled, manual, follower] =
        ["Ruled", "Manual", "Follower"].map(|name| fake.add(name, NodeClass::PlaybackStream));
    let system = DeviceRef::Channel("system".into());
    let config = || RoutingConfig {
        rules: vec![RoutingRule::playback("Ruled", music())],
        default_sink: Some(system.clone()),
        auto_capture: true,
        desktop_device: true,
        app_devices: vec!["Manual".into()],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config());
    let game = DeviceRef::Channel("game".into());
    router.move_stream(manual, Some(&game)).unwrap();
    assert_eq!(router.reconcile(), []);
    let is_in = |stream, device: &str| fake.device_of(stream).iter().any(|name| name == device);
    let devices = [(ruled, "music"), (manual, "game"), (follower, "system")];
    for (stream, channel) in devices {
        assert!(is_in(stream, &format!("test.channel.{channel}")));
    }

    // The channels end one by one, and then with the mixer.
    reconfigure(&router, |c| {
        c.channels.retain(|channel| channel.id != "music")
    });
    eventually(|| fake.calls("remove test.channel.music") == 1);
    assert_eq!(*fake.paused.lock(), [""; 0]);
    reconfigure(&router, |c| c.enabled = false);
    eventually(|| fake.live.get().devices(Direction::Playback).count() == 1);
    assert_eq!(*fake.paused.lock(), [""; 0]);
    for stream in [ruled, manual, follower] {
        assert_eq!(fake.device_of(stream), ["speakers"]);
    }

    // And with the program.
    router.set_config(config());
    assert_eq!(router.reconcile(), []);
    router.move_stream(manual, Some(&game)).unwrap();
    assert!(is_in(ruled, "test.channel.music"));
    drop(router);
    assert_eq!(*fake.paused.lock(), [""; 0]);
    assert_eq!(fake.live.get().devices(Direction::Playback).count(), 1);
}

#[test]
fn an_application_is_copied_apart_wherever_it_plays() {
    let fake = Fake::new();
    let [game, ruled] = ["game", "ruled"].map(|name| fake.add(name, NodeClass::PlaybackStream));
    fake.change(|g| {
        for (id, name) in [(game, "Game: One"), (ruled, "Ruled")] {
            g.nodes.get_mut(&id).unwrap().app.name = name.into();
        }
    });
    let music = DeviceRef::Channel("music".into());
    let config = RoutingConfig {
        rules: vec![RoutingRule::playback("Ruled", music)],
        ..RoutingConfig::default()
    };
    let router = start(&fake, config);
    let both = |c: &mut RoutingConfig| {
        c.app_devices = vec!["Game: One".into(), "Ruled".into()];
        c.desktop_device = true;
    };
    assert_eq!(reconfigure(&router, both), []);
    let devices_of = |stream| {
        let mut devices = fake.device_of(stream);
        devices.sort();
        devices
    };
    // They go on where they were.
    assert_eq!(
        devices_of(game),
        ["speakers", "test.app.game__one", "test.desktop"]
    );
    assert_eq!(devices_of(ruled), ["test.app.ruled", "test.channel.music"]);
    assert_eq!(reconfigure(&router, |c| c.app_devices.clear()), []);
    assert_eq!(fake.device_of(game), ["speakers", "test.desktop"]);
    assert_eq!(fake.device_of(ruled), ["test.channel.music"]);
}

/// On macOS the outputs of the channels are taps, which nobody else can record from.
#[test]
fn private_sinks_serve_the_channels_and_cables_the_rest() {
    let fake = Fake::with(Capabilities {
        virtual_sinks: true,
        private_sinks: true,
        move_playback: true,
        moves_whole_process: true,
        ..Capabilities::none()
    });
    let mut config = with_rules(Vec::new());
    config.microphone_device = false;
    config.stream_device = true;
    let router = Router::start(fake.clone(), config, RouterOptions::default()).unwrap();
    let unsupported = |e: &RoutingError| matches!(e, RoutingError::Unsupported(_));
    let errors = router.reconcile();
    assert!(errors.iter().any(unsupported), "no cable: {errors:?}");
    let devices = router.devices();
    let is_channel = |device: &DeckDevice| matches!(device, DeckDevice::Channel(_));
    assert!(!devices.is_empty() && devices.keys().all(is_channel));

    let cable = fake.add("BlackHole 2ch", NodeClass::Sink);
    fake.add("BlackHole 2ch", NodeClass::Source);
    assert_eq!(router.reconcile(), []);
    let stream = router.resolve(&DeviceRef::Stream, Direction::Playback);
    assert_eq!(stream.map(|node| node.id), Some(cable));
}

mod cables;
mod microphone;
// Muting the user and not the sounds.
mod mute;

mod routes;

/// Core Audio in small: the channels are taps, for which macOS asks the user.
mod taps {
    use super::*;
    use crate::taps::{AudioProcess, Contents, NoTap, TapMaker, Taps};

    /// What the user has answered. `None` while they are being asked.
    #[derive(Clone, Default)]
    struct Answer(Arc<Mutex<Option<bool>>>);

    impl Answer {
        fn check(&self) -> std::result::Result<(), NoTap> {
            match *self.0.lock() {
                None => Err(NoTap::NotYet),
                Some(true) => Ok(()),
                Some(false) => Err(NoTap::Failed(denied())),
            }
        }
    }

    impl TapMaker for Answer {
        type Tap = ();
        fn make(&self, _: &DeviceSpec, _: &Contents, _: bool) -> std::result::Result<(), NoTap> {
            self.check()
        }
        fn change(&self, _: &(), _: &Contents) -> std::result::Result<(), NoTap> {
            Ok(())
        }
        fn is_allowed(&self) -> bool {
            *self.0.lock() != Some(false)
        }
    }

    fn denied() -> RoutingError {
        RoutingError::Permission {
            what: "record what other applications play".into(),
            hint: "allow it in the settings".into(),
        }
    }

    pub(super) struct Mac {
        /// The devices and applications without the taps.
        pub system: Mutex<Graph>,
        live: Arc<crate::live::LiveGraph>,
        taps: Mutex<Taps<Answer>>,
        answer: Answer,
        moves: Mutex<u32>,
    }

    const APP: NodeId = NodeId(70);
    const PID: u32 = 1;

    impl Mac {
        pub fn new(answer: Option<bool>) -> Arc<Self> {
            let mut graph = Graph {
                has_session_manager: true,
                ..Graph::default()
            };
            let speakers = add_node(&mut graph, 1, "speakers", NodeClass::Sink, &[]);
            graph.defaults.sink = Some("speakers".into());
            graph.configured_defaults.sink = Some("speakers".into());
            add_node(&mut graph, APP.0, "App", NodeClass::PlaybackStream, &[]);
            let app = graph.nodes.get_mut(&APP).unwrap();
            app.attached_to = Some(speakers);
            // Any process but this one, whose sound is left alone.
            app.app.process_id = Some(PID);
            let asked = Answer(Arc::new(Mutex::new(answer)));
            let mac = Arc::new(Self {
                system: Mutex::new(graph),
                live: Arc::default(),
                taps: Mutex::new(Taps::new(asked.clone(), |_| Some(1))),
                answer: asked,
                moves: Mutex::default(),
            });
            mac.poll();
            mac
        }

        /// What the thread that polls does every second.
        pub fn poll(&self) {
            self.live.update(|| self.snapshot()).unwrap();
        }

        fn answer(&self, allowed: bool) {
            *self.answer.0.lock() = Some(allowed);
            self.poll();
        }

        pub fn plays_on(&self) -> String {
            let graph = self.live.get();
            graph.nodes[&graph.nodes[&APP].attached_to.unwrap()]
                .name
                .clone()
        }
    }

    impl RoutingBackend for Mac {
        fn name(&self) -> &'static str {
            "taps"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                virtual_sinks: true,
                private_sinks: true,
                move_playback: true,
                moves_whole_process: true,
                set_defaults: true,
                ..Capabilities::none()
            }
        }
        fn graph(&self) -> Arc<Graph> {
            self.live.get()
        }
        fn snapshot(&self) -> Result<Graph> {
            let mut graph = self.system.lock().clone();
            let mut taps = self.taps.lock();
            let playing = graph.nodes.get(&APP).map(|_| AudioProcess {
                object: 70,
                pid: PID,
            });
            if taps.follow(playing.into_iter().collect()) {
                self.live.events.publish(GraphEvent::ProblemsChanged);
            }
            taps.show(&mut graph);
            Ok(graph)
        }
        fn subscribe(&self) -> flume::Receiver<GraphEvent> {
            self.live.events.subscribe()
        }
        fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
            let node = self.taps.lock().create(spec, &OwnerTag::current("test"));
            self.poll();
            Ok(VirtualDevice {
                node,
                serial: node.0,
                spec: spec.clone(),
            })
        }
        fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
            self.taps.lock().remove(device.node);
            self.poll();
            Ok(())
        }
        fn reclaim_stale(&self) -> Result<Vec<String>> {
            Ok(Vec::new())
        }
        fn link_ports(&self, _: PortId, _: PortId) -> Result<()> {
            unreachable!("no links here")
        }
        fn unlink_ports(&self, _: PortId, _: PortId) -> Result<()> {
            unreachable!("no links here")
        }
        fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<MoveOutcome> {
            *self.moves.lock() += 1;
            let pid = self.live.get().nodes[&stream].app.process_id.unwrap();
            let is_there = self.taps.lock().assign(pid, device)?;
            self.poll();
            Ok(match is_there {
                true => MoveOutcome::Moved,
                false => MoveOutcome::Pending,
            })
        }
        fn copy_streams(&self, device: NodeId, streams: &[NodeId]) -> Result<()> {
            let processes = streams.iter().map(|_| PID).collect();
            self.taps.lock().copy(device, processes)?;
            self.poll();
            Ok(())
        }
        fn device_problem(&self, device: NodeId) -> Option<RoutingError> {
            self.taps.lock().problem_of(device)
        }
        fn set_volume(&self, _: NodeId, _: f32) -> Result<()> {
            Ok(())
        }
        fn set_mute(&self, _: NodeId, _: bool) -> Result<()> {
            Ok(())
        }
        fn set_default(&self, _: Direction, name: Option<&str>) -> Result<()> {
            let graph = self.live.get();
            let device = name.and_then(|name| graph.node_by_name(name)).unwrap().id;
            let ours = Taps::<Answer>::is_sink(device).then_some(device);
            self.taps.lock().set_default(ours)?;
            self.poll();
            Ok(())
        }
    }

    pub(super) fn music_only() -> RoutingConfig {
        channels(Vec::new())
    }

    /// Only the channels, so that nothing else can fail.
    fn channels(rules: Vec<RoutingRule>) -> RoutingConfig {
        RoutingConfig {
            microphone_device: false,
            stream_device: false,
            ..with_rules(rules)
        }
    }

    /// The failures that were reported and not taken back, and how often there was a report.
    #[derive(Default)]
    struct Told {
        now: BTreeSet<String>,
        reports: u32,
    }

    impl Told {
        fn read(&mut self, events: &flume::Receiver<RouterEvent>) {
            for event in events.try_iter() {
                match event {
                    RouterEvent::Failed { action, error } => {
                        assert_eq!(error, denied());
                        self.now.insert(action);
                        self.reports += 1;
                    }
                    RouterEvent::Resolved { action } => assert!(self.now.remove(&action)),
                    _ => {}
                }
            }
        }
    }

    const MOVE: &str = "move App to Rizzy Deck: Music";

    /// Refuses, checks what is told, and allows it in the end.
    fn change_of_mind(mac: &Mac, router: &Router, action: &str, device: &str) {
        let events = router.subscribe();
        let mut told = Told::default();
        for _ in 0..3 {
            mac.poll();
            assert_eq!(router.reconcile(), [], "no answer is no failure");
        }
        mac.answer(false);
        let mut wait = |wanted: &[&str]| {
            eventually(|| router.reconcile().is_empty() == wanted.is_empty());
            let now = || {
                told.read(&events);
                told.now.iter().eq(wanted)
            };
            let now = std::cell::RefCell::new(now);
            eventually(|| now.borrow_mut()());
        };
        wait(&[action]);
        assert_eq!(router.failures(), [(action.to_owned(), denied())]);
        assert_eq!(mac.plays_on(), "speakers");
        for _ in 0..10 {
            mac.poll();
            assert_eq!(router.reconcile(), [denied()]);
        }
        // Allowed later in the settings of the system.
        mac.answer(true);
        wait(&[]);
        eventually(|| mac.plays_on() == device);
        assert_eq!(told.reports, 1);
        assert_eq!(router.failures(), []);
    }

    #[test]
    fn a_late_refusal_of_a_rule_is_reported_and_can_be_taken_back() {
        let mac = Mac::new(None);
        let config = channels(vec![RoutingRule::playback("app", music())]);
        let router = Router::start(mac.clone(), config, options()).unwrap();
        router.reconcile();
        assert_eq!(*mac.moves.lock(), 1);
        change_of_mind(&mac, &router, MOVE, "test.channel.music");
    }

    #[test]
    fn a_late_refusal_of_a_move_by_hand_is_reported_and_can_be_taken_back() {
        let mac = Mac::new(None);
        let router = Router::start(mac.clone(), channels(Vec::new()), options()).unwrap();
        router.reconcile();
        let outcome = router.move_stream(APP, Some(&music()));
        assert_eq!(outcome, Ok(MoveOutcome::Pending));
        change_of_mind(&mac, &router, MOVE, "test.channel.music");
    }

    #[test]
    fn a_late_refusal_of_a_default_device_is_reported_and_can_be_taken_back() {
        let mac = Mac::new(None);
        let config = RoutingConfig {
            default_sink: Some(DeviceRef::Channel("system".into())),
            ..channels(Vec::new())
        };
        let router = Router::start(mac.clone(), config, options()).unwrap();
        router.reconcile();
        let action = "make Rizzy Deck: System the default";
        change_of_mind(&mac, &router, action, "test.channel.system");
    }

    #[test]
    fn a_silent_application_is_moved_when_it_plays_again() {
        // Refused after the question, and before it.
        for answer in [None, Some(false)] {
            let mac = Mac::new(answer);
            let config = channels(vec![RoutingRule::playback("app", music())]);
            let router = Router::start(mac.clone(), config, options()).unwrap();
            router.reconcile();
            mac.answer(false);
            eventually(|| router.reconcile() == [denied()]);
            let app = mac.system.lock().nodes.remove(&APP).unwrap();
            mac.poll();
            mac.answer(true);
            eventually(|| router.reconcile().is_empty());
            mac.system.lock().nodes.insert(APP, app);
            mac.poll();
            eventually(|| mac.plays_on() == "test.channel.music");
            assert_eq!(router.reconcile(), []);
        }
    }

    #[test]
    fn what_was_refused_before_the_start_works_once_it_is_allowed() {
        let mac = Mac::new(Some(false));
        let config = channels(vec![RoutingRule::playback("app", music())]);
        let router = Router::start(mac.clone(), config, options()).unwrap();
        eventually(|| router.reconcile() == [denied()]);
        // The worker may still try once more, because it hears of the problem.
        std::thread::sleep(SETTLE * 4);
        let before = *mac.moves.lock();
        for _ in 0..10 {
            mac.poll();
            router.reconcile();
        }
        assert_eq!(*mac.moves.lock(), before, "nobody is asked again and again");
        mac.answer(true);
        eventually(|| mac.plays_on() == "test.channel.music");
        assert_eq!(router.reconcile(), []);
        assert_eq!(router.shutdown(), []);
    }
}

/// Nobody looks at processes before the default rules are on, and a channel that is gone is no problem.
#[test]
fn default_rules_are_quiet() {
    let fake = Fake::new();
    let game = with_a_game(&fake);
    let router = start(&fake, RoutingConfig::default());
    assert_eq!(fake.device_of(game), ["speakers"], "nobody has said yes");
    assert!(fake.processes.looks.lock().is_empty());
    reconfigure(&router, |config| config.default_rules.enabled = Some(true));
    eventually(|| fake.device_of(game) == ["test.channel.game"]);
    let steam = &crate::defaults::default_rule("game.steam").unwrap().id;
    assert_eq!(router.why(), [(game, RuleOwner::Default(steam))].into());
    reconfigure(&router, |config| config.channels.retain(|c| c.id != "game"));
    eventually(|| fake.device_of(game) == ["speakers"]);
    assert!(router.failures().is_empty(), "{:?}", router.failures());
    assert!(router.why().is_empty());
}
