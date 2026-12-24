use super::*;
use crate::device::{Capabilities, DeviceSpec};
use crate::graph::tests::{add_node, link};
use crate::graph::{Defaults, NodeClass, Volume};
use crate::mic::{MicControl, MicRules};
use crate::ownership::{OwnerTag, stale_devices};
use crate::rules::RoutingRule;
use std::time::Instant;

/// An audio server in memory, whose streams go to the default device by themselves.
struct Fake {
    live: Arc<crate::live::LiveGraph>,
    graph: Mutex<Graph>,
    next: Mutex<u64>,
    owner: OwnerTag,
    capabilities: Capabilities,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new() -> Arc<Self> {
        Self::with(Capabilities {
            virtual_sinks: true,
            virtual_sources: true,
            port_links: true,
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
            calls: Mutex::default(),
        };
        fake.add("speakers", NodeClass::Sink);
        fake.add("mic", NodeClass::Source);
        fake.change(|g| {
            g.defaults.sink = Some("speakers".into());
            g.defaults.source = Some("mic".into());
        });
        Arc::new(fake)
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

    fn device_of(&self, stream: NodeId) -> Vec<String> {
        let graph = self.live.get();
        let devices = graph.devices_of(stream);
        devices
            .iter()
            .map(|d| graph.nodes[d].name.clone())
            .collect()
    }

    fn call(&self, text: String) {
        self.calls.lock().push(text);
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
    g.links
        .retain(|l| l.output_node != stream && l.input_node != stream);
    if let Some(device) = device {
        match direction {
            Direction::Playback => link(g, stream, device),
            Direction::Recording => link(g, device, stream),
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
    fn snapshot(&self) -> Result<Graph> {
        Ok(self.graph.lock().clone())
    }
    fn subscribe(&self) -> flume::Receiver<GraphEvent> {
        self.live.events.subscribe()
    }
    fn create_device(&self, spec: &DeviceSpec) -> Result<VirtualDevice> {
        self.call(format!("create {}", spec.name));
        if spec.name.contains("broken") {
            return Err(RoutingError::Unavailable("broken".into()));
        }
        let class = match spec.direction {
            Direction::Playback => NodeClass::Sink,
            Direction::Recording => NodeClass::Source,
        };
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
    fn remove_device(&self, device: &VirtualDevice) -> Result<()> {
        self.call(format!("remove {}", device.spec.name));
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
        self.change(|g| {
            g.links.push(crate::graph::Link {
                id: output.0 * 10_000 + input.0,
                output_node: g.ports[&output].node,
                output_port: output,
                input_node: g.ports[&input].node,
                input_port: input,
            });
        });
        Ok(())
    }
    fn unlink_ports(&self, output: PortId, input: PortId) -> Result<()> {
        let same = |l: &crate::graph::Link| l.output_port == output && l.input_port == input;
        self.change(|g| g.links.retain(|l| !same(l)));
        Ok(())
    }
    fn move_stream(&self, stream: NodeId, device: Option<NodeId>) -> Result<()> {
        self.change(|g| {
            let name = device.map(|d| g.nodes[&d].name.clone());
            self.call(format!("move {} {name:?}", g.nodes[&stream].name));
            g.nodes.get_mut(&stream).unwrap().target = device.map(|d| d.to_string());
            settle(g, stream);
        });
        Ok(())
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
    fn set_mute(&self, node: NodeId, muted: bool) -> Result<()> {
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
        self.change(|g| {
            g.configured_defaults
                .set(direction, name.map(str::to_owned));
            let fallback = match direction {
                Direction::Playback => "speakers",
                Direction::Recording => "mic",
            };
            let effective = name.unwrap_or(fallback);
            g.defaults.set(direction, Some(effective.to_owned()));
        });
        Ok(())
    }
}

fn options() -> RouterOptions {
    RouterOptions {
        namespace: "test".into(),
        state_file: None,
    }
}

fn start(fake: &Arc<Fake>, config: RoutingConfig) -> Router {
    let router = Router::start(fake.clone(), config, options()).unwrap();
    assert_eq!(router.reconcile(), []);
    router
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
    eventually(|| router.devices()[&DeckDevice::Stream].node != id);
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
    router.reconcile();
    eventually(|| router.devices().len() == 7);
    router.reconcile();
    let tries = || {
        let calls = fake.calls.lock();
        calls.iter().filter(|c| c.contains("broken")).count()
    };
    assert_eq!(tries(), 1);
    router.set_config(config);
    eventually(|| tries() == 2);
}

#[test]
fn without_virtual_devices_an_installed_cable_is_used() {
    let fake = Fake::with(Capabilities::none());
    let sink = fake.add("CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink);
    let source = fake.add("CABLE Output (VB-Audio Virtual Cable)", NodeClass::Source);
    let mut config = RoutingConfig::default();
    config.channels[0].device = Some("speakers".into());
    let router = start(&fake, config);
    assert!(router.devices().is_empty());
    let microphone = |direction| {
        let node = router.resolve(&DeviceRef::Microphone, direction);
        node.map(|n| n.id)
    };
    assert_eq!(microphone(Direction::Playback), Some(sink));
    assert_eq!(microphone(Direction::Recording), Some(source));
    let game = DeviceRef::Channel("game".into());
    assert!(router.resolve(&game, Direction::Playback).is_some());
    assert!(router.resolve(&music(), Direction::Playback).is_none());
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
